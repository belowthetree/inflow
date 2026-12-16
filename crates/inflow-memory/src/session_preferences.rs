//! Session-end candidate preferences (T5.3b, off by default).
//!
//! After a conversation ends the core may hand the remembered labels of the
//! entries an answer cited to [`MemoryService::propose_session_preferences`].
//! This module turns at most three of those labels into **candidate**
//! preferences the user can confirm or reject:
//!
//! * the setting `memory_settings.session_preference_candidates` gates the whole
//!   path; while it is off (the default) the call writes nothing at all;
//! * a session needs at least two persisted user turns and a label needs at
//!   least two cited entries before it can become a candidate;
//! * the title and body are pure deterministic templates over the label and
//!   counts: query text, model answers, entry title/body content and free text
//!   never enter the candidate, its audit row or any diagnostic;
//! * an entry is created with `origin = rule`, `is_derived = true`,
//!   `status = candidate`, `normal` / `local_only`, plus one `message` evidence
//!   link, so it stays out of every context and retrieval surface until the user
//!   confirms it (the existing entry service and context rules own that gating);
//! * existing candidates are matched by the **label** (`subject_json`), never by
//!   title/content and never across user/agent entries: a later session with a
//!   different turn/item count only adds one idempotent evidence link (the entry
//!   keeps its first title/content and revision), and at most
//!   [`MAX_SESSION_PREFERENCE_EVIDENCE_LINKS`] links are ever added;
//! * the evidence sequence is the session's latest persisted user message; a
//!   session without one is `skipped_reason = "no_session_message"` with zero
//!   writes, and a sequence gap can never fail the transaction;
//! * a forgotten label (the label-level suppression row written by `forget`) is
//!   skipped without an error, even when the counts changed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Map, Value};

use inflow_domain::enums::{ActorKind, CloudPolicy, SecurityLevel};
use inflow_domain::models::JsonMap;
use inflow_domain::{IwError, Locale, Result};
use inflow_storage::db::storage_error;

use crate::contracts::{subject_json, MemoryKind, MemoryStatus};
use crate::entries::{record_audit, AuditRecord, EntryCreate, EntryService, MemoryAuditOutcome};
use crate::entry_store::subject_filter;
use crate::evidence::EvidenceRequest;
use crate::settings::load_memory_settings;
use crate::timezones::truncate_micros;

/// Longest candidate title; the template is truncated to this many characters.
pub const MAX_CANDIDATE_TITLE_CHARS: usize = 120;
/// Longest candidate body; the template is truncated to this many characters.
pub const MAX_CANDIDATE_CONTENT_CHARS: usize = 300;
/// Hard cap on candidates per call, independent of the caller's request.
pub const MAX_SESSION_PREFERENCE_CANDIDATES: u32 = 3;
/// Minimum persisted user turns before a session may propose a preference.
pub const MIN_SESSION_PREFERENCE_TURNS: u32 = 2;
/// Minimum cited entries a label needs before it can become a candidate.
pub const MIN_LABEL_ITEMS: usize = 2;
/// Evidence links one candidate may accumulate before refreshes stop linking.
pub const MAX_SESSION_PREFERENCE_EVIDENCE_LINKS: i64 = 20;
/// Audit operation of one created session preference candidate.
pub const SESSION_PREFERENCE_AUDIT_OPERATION: &str = "session_preference_candidate";

/// One recalled label of the entries an answer cited.
///
/// `subject_type` is only ever `category` or `tag`; the core builds these from
/// the authoritative item metadata and never from free text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLabel {
    pub subject_type: String,
    pub value: String,
    pub item_ids: Vec<String>,
}

/// One bounded session-end preference proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPreferenceRequest {
    pub session_id: String,
    /// Persisted user turns of the session at proposal time.
    pub turns: u32,
    pub labels: Vec<SessionLabel>,
    /// Caller cap; clamped to [`MAX_SESSION_PREFERENCE_CANDIDATES`].
    pub max_candidates: u32,
}

/// Entry ids created and refreshed by one proposal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionPreferenceOutcome {
    pub created: Vec<String>,
    pub refreshed: Vec<String>,
    pub skipped_reason: Option<String>,
}

impl SessionPreferenceOutcome {
    fn skipped(reason: &str) -> Self {
        Self {
            created: Vec::new(),
            refreshed: Vec::new(),
            skipped_reason: Some(reason.to_owned()),
        }
    }
}

/// Propose bounded candidate preferences in the caller's transaction.
///
/// The function never opens its own transaction: the settings load, every entry
/// create, each evidence link/recompute, the audit row and the outbox rows
/// commit or roll back together. It is the body of
/// [`crate::MemoryService::propose_session_preferences`].
pub(crate) fn propose_session_preferences_in(
    tx: &Transaction<'_>,
    data_dir: &Path,
    request: &SessionPreferenceRequest,
    now: DateTime<Utc>,
    locale: Locale,
) -> Result<SessionPreferenceOutcome> {
    let now = truncate_micros(now);
    let settings = load_memory_settings(tx)?;
    if !settings.session_preference_candidates {
        return Ok(SessionPreferenceOutcome::skipped("disabled"));
    }
    if request.turns < MIN_SESSION_PREFERENCE_TURNS {
        return Ok(SessionPreferenceOutcome::skipped("insufficient_turns"));
    }
    // The evidence source is the session's latest persisted user message, not
    // the caller's turn counter: a gap in the sequence can therefore never make
    // the whole transaction fail.
    let Some(sequence) = latest_user_message_sequence(tx, &request.session_id)? else {
        return Ok(SessionPreferenceOutcome::skipped("no_session_message"));
    };
    let ranked = ranked_labels(request);
    let limit = request
        .max_candidates
        .min(MAX_SESSION_PREFERENCE_CANDIDATES) as usize;
    if limit == 0 {
        return Ok(SessionPreferenceOutcome::default());
    }
    let entries = EntryService::new(data_dir);
    let mut outcome = SessionPreferenceOutcome::default();
    for (item_count, subject_type, value) in ranked.into_iter().take(limit) {
        let (raw_title, raw_content) = match locale {
            Locale::ZhCn => (
                format!("会话偏好候选：{subject_type}={value}"),
                format!(
                    "该会话中 {} 次提问的答案集中在 {subject_type}={value}（{item_count} 条条目）。",
                    request.turns
                ),
            ),
            Locale::En => (
                format!("Session preference candidate: {subject_type}={value}"),
                format!(
                    "Answers across {} turns in this session focused on {subject_type}={value} ({item_count} items).",
                    request.turns
                ),
            ),
        };
        let title = truncate_chars(&raw_title, MAX_CANDIDATE_TITLE_CHARS);
        let content = truncate_chars(&raw_content, MAX_CANDIDATE_CONTENT_CHARS);
        let subject = vec![subject_filter(&subject_type, &value)];
        let encoded_subject = subject_json(&subject)?;
        // Forgotten labels are checked by their label-level signature, not by
        // this call's template text: a different turn/item count must not
        // resurrect a forgotten label.
        if entries
            .suppressions()
            .check_session_label_identity(tx, &encoded_subject)?
            .is_some()
        {
            // Forgotten semantics are skipped, never recreated or reported.
            continue;
        }
        let evidence = message_evidence(&request.session_id, sequence);
        match find_existing_entry_id(tx, &encoded_subject)? {
            Some((entry_id, evidence_count)) => {
                // One idempotent evidence link; a repeated call inserts nothing.
                // The cap keeps a long-lived candidate from growing forever and
                // still reports the refresh.
                if evidence_count < MAX_SESSION_PREFERENCE_EVIDENCE_LINKS {
                    entries.link_evidence(tx, &entry_id, &evidence, now)?;
                }
                outcome.refreshed.push(entry_id);
            }
            None => {
                let created = create_candidate(tx, &entries, &subject, &title, &content, now)?;
                let entry_id = created
                    .get("entry_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| IwError::internal("session preference entry has no id"))?
                    .to_owned();
                entries.link_evidence(tx, &entry_id, &evidence, now)?;
                let mut details = Map::new();
                details.insert("subject_type".to_owned(), json!(subject_type));
                details.insert("subject_value".to_owned(), json!(value));
                details.insert("turns".to_owned(), json!(request.turns));
                details.insert("item_count".to_owned(), json!(item_count));
                record_audit(
                    tx,
                    AuditRecord {
                        operation: SESSION_PREFERENCE_AUDIT_OPERATION,
                        actor: ActorKind::Rule.as_str(),
                        outcome: MemoryAuditOutcome::Ok,
                        target_kind: Some("memory_entry"),
                        target_id: Some(&entry_id),
                        details: &details,
                        now,
                    },
                )?;
                outcome.created.push(entry_id);
            }
        }
    }
    Ok(outcome)
}

/// Create the derived candidate; the entry service forces the safe policy.
fn create_candidate(
    tx: &Transaction<'_>,
    entries: &EntryService,
    subject: &[JsonMap],
    title: &str,
    content: &str,
    now: DateTime<Utc>,
) -> Result<Value> {
    let mut create = EntryCreate::new(MemoryKind::Preference, title, content);
    create.subject = subject;
    create.status = MemoryStatus::Candidate;
    create.origin = ActorKind::Rule;
    create.security_level = SecurityLevel::Normal;
    create.cloud_policy = CloudPolicy::LocalOnly;
    create.actor = ActorKind::Rule.as_str();
    entries.create(tx, &create, now)
}

/// One `message` evidence source for the session's newest persisted user turn.
fn message_evidence(session_id: &str, sequence: i64) -> EvidenceRequest<'_> {
    let mut evidence = EvidenceRequest::new("message");
    evidence.message_session_id = Some(session_id);
    evidence.message_sequence = Some(sequence);
    evidence
}

/// The newest persisted user-message sequence of one session, if any.
///
/// A session whose user messages were never written (or whose history was
/// deleted) has no usable evidence source and the caller reports
/// `no_session_message` instead of failing the transaction.
fn latest_user_message_sequence(conn: &Connection, session_id: &str) -> Result<Option<i64>> {
    let sequence: Option<i64> = conn
        .query_row(
            "SELECT MAX(sequence) FROM agent_messages \
             WHERE session_id = ?1 AND role = 'user'",
            [session_id],
            |row| row.get(0),
        )
        .map_err(|error| storage_error("failed to read the latest user message", &error))?;
    Ok(sequence)
}

/// Labels merged by identity, filtered to at least two cited entries and ranked
/// by `item_ids.len() DESC, subject_type ASC, value ASC`.
fn ranked_labels(request: &SessionPreferenceRequest) -> Vec<(usize, String, String)> {
    let mut merged: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for label in &request.labels {
        let subject_type = label.subject_type.trim();
        let value = label.value.trim();
        if !matches!(subject_type, "category" | "tag") || value.is_empty() {
            continue;
        }
        let item_ids = merged
            .entry((subject_type.to_owned(), value.to_owned()))
            .or_default();
        for item_id in &label.item_ids {
            let item_id = item_id.trim();
            if !item_id.is_empty() {
                item_ids.insert(item_id.to_owned());
            }
        }
    }
    let mut ranked: Vec<(usize, String, String)> = merged
        .into_iter()
        .filter(|(_, item_ids)| item_ids.len() >= MIN_LABEL_ITEMS)
        .map(|((subject_type, value), item_ids)| (item_ids.len(), subject_type, value))
        .collect();
    ranked.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.2.cmp(&right.2))
    });
    ranked
}

/// The newest derived candidate with exactly this label identity, plus its
/// current evidence-link count.
///
/// Matching is by `(kind = preference, intent IS NULL, origin = rule,
/// is_derived = 1, subject_json)` only: the template title/content carry the
/// turn/item counts, so including them would create a new candidate per session.
/// A user- or agent-authored entry with the same subject is never matched (their
/// evidence chain must stay untouched). `memory_entries` only holds live entries
/// (a forget hard-deletes the row and leaves a suppression instead), and a match
/// of any status (candidate / active / rejected) is refreshed, never re-created.
fn find_existing_entry_id(
    conn: &Transaction<'_>,
    subject_json: &str,
) -> Result<Option<(String, i64)>> {
    conn.query_row(
        "SELECT m.id, \
         (SELECT COUNT(*) FROM memory_evidence e WHERE e.entry_id = m.id) \
         FROM memory_entries m \
         WHERE m.kind = 'preference' AND m.intent IS NULL AND m.origin = 'rule' \
         AND m.is_derived = 1 AND m.subject_json = ?1 \
         ORDER BY (m.status = 'rejected') ASC, m.updated_at DESC, m.id DESC LIMIT 1",
        params![subject_json],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(|error| storage_error("failed to look up a session preference entry", &error))
}

/// Keep at most `maximum` Unicode scalars of the deterministic template.
fn truncate_chars(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}
