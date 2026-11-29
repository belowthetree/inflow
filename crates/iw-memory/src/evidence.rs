//! Versioned evidence links for semantic memory entries.
//!
//! `memory_evidence` is the only place where a memory entry points at the
//! authoritative data it was derived from. One row links exactly one source
//! (`event` / `message` / `item` / `user_confirmation`); the row stores the
//! source revision, hash and policy observed at link time so a later reader can
//! prove the entry still describes the same source.
//!
//! This module owns four things:
//!
//! * the strict single-source rule (the table CHECK is mirrored by explicit,
//!   stable validation so callers get a `memory_invalid_query` error instead of
//!   a raw SQLite constraint failure);
//! * the strictest security/cloud policy of an evidence chain
//!   (`private > normal`, `local_only > cloud_allowed`; unknown values fail
//!   closed);
//! * source revision/hash change detection: an `item` link stores an explicit
//!   `source_revision` and `source_hash` -- never "latest" -- and a newer
//!   authoritative revision, a changed document hash, a deleted item/message or
//!   a secret escalation turns the link into `source_changed` /
//!   `source_deleted` / `security_escalated`;
//! * the entry service's evidence refresh input: the strictest state/policy and
//!   the counts it needs to decide whether a semantic revision is required.
//!
//! Policy merging is tighten-only: an evidence refresh can make an entry
//! stricter (`normal` -> `private`, `cloud_allowed` -> `local_only`) but it never
//! loosens it, so removing an evidence row can never silently re-expose content.
//!
//! No source content is copied here; only ids, revisions, hashes and policy.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use uuid::Uuid;

use iw_domain::enums::{CloudPolicy, SecurityLevel};
use iw_domain::{ErrorCode, IwError, Result};
use iw_storage::db::{ts_from_micros, ts_from_micros_opt, ts_to_micros};

use crate::contracts::MemoryEvidenceState;
use crate::entry_store::EntrySnapshot;
use crate::timezones::{format_utc_micros, truncate_micros};

/// Every evidence type; each row uses exactly one of the matching source ids.
pub const EVIDENCE_TYPES: [&str; 4] = ["event", "message", "item", "user_confirmation"];

/// Source-change reasons that force a semantic evidence-epoch bump.
pub const SOURCE_CHANGE_REASONS: [&str; 3] =
    ["source_changed", "source_deleted", "security_escalated"];

/// One persisted `memory_evidence` row.
#[derive(Debug, Clone, PartialEq)]
pub struct EvidenceLink {
    pub evidence_id: String,
    pub entry_id: String,
    pub evidence_type: String,
    pub event_id: Option<String>,
    pub message_session_id: Option<String>,
    pub message_sequence: Option<i64>,
    pub item_id: Option<String>,
    pub confirmation_revision: Option<u32>,
    pub source_revision: Option<u32>,
    pub source_hash: Option<String>,
    pub observed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
}

impl EvidenceLink {
    /// JSON-safe DTO (ids only, never source content).
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "evidence_id": self.evidence_id,
            "entry_id": self.entry_id,
            "evidence_type": self.evidence_type,
            "event_id": self.event_id,
            "message_session_id": self.message_session_id,
            "message_sequence": self.message_sequence,
            "item_id": self.item_id,
            "confirmation_revision": self.confirmation_revision,
            "source_revision": self.source_revision,
            "source_hash": self.source_hash,
            "observed_at": self.observed_at.map(format_utc_micros),
            "created_at": format_utc_micros(self.created_at),
            "security_level": self.security_level.as_str(),
            "cloud_policy": self.cloud_policy.as_str(),
        })
    }
}

/// Input for linking exactly one source to one entry.
#[derive(Debug, Clone)]
pub struct EvidenceRequest<'a> {
    pub evidence_type: &'a str,
    pub event_id: Option<&'a str>,
    pub message_session_id: Option<&'a str>,
    pub message_sequence: Option<i64>,
    pub item_id: Option<&'a str>,
    pub confirmation_revision: Option<u32>,
    pub source_revision: Option<u32>,
    pub source_hash: Option<&'a str>,
    pub observed_at: Option<DateTime<Utc>>,
}

impl<'a> EvidenceRequest<'a> {
    /// Start a request for one evidence type.
    #[must_use]
    pub fn new(evidence_type: &'a str) -> Self {
        Self {
            evidence_type,
            event_id: None,
            message_session_id: None,
            message_sequence: None,
            item_id: None,
            confirmation_revision: None,
            source_revision: None,
            source_hash: None,
            observed_at: None,
        }
    }
}

/// One validation reason and how many links it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceReason {
    pub code: String,
    pub count: usize,
}

/// Read-only verdict for one evidence link.
#[derive(Debug, Clone, PartialEq)]
pub struct EvidenceVerdict {
    pub link: EvidenceLink,
    pub valid: bool,
    pub reason: Option<String>,
    pub quarantined: bool,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
}

impl EvidenceVerdict {
    /// JSON-safe report including the per-link validation outcome.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut payload = self.link.to_value();
        if let Value::Object(map) = &mut payload {
            map.insert(
                "validation".to_owned(),
                Value::String(if self.valid { "valid" } else { "invalid" }.to_owned()),
            );
            map.insert(
                "reason".to_owned(),
                self.reason.clone().map_or(Value::Null, Value::String),
            );
            map.insert(
                "current_security_level".to_owned(),
                Value::String(self.security_level.as_str().to_owned()),
            );
            map.insert(
                "current_cloud_policy".to_owned(),
                Value::String(self.cloud_policy.as_str().to_owned()),
            );
        }
        payload
    }
}

/// Full evidence evaluation for one entry.
#[derive(Debug, Clone, PartialEq)]
pub struct EvidenceEvaluation {
    pub state: MemoryEvidenceState,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
    pub reasons: Vec<EvidenceReason>,
    pub link_count: usize,
    pub valid_count: usize,
    pub stale_count: usize,
    pub quarantined_count: usize,
    pub source_changes: usize,
    pub policy_changes: usize,
    pub last_evidence_at: Option<DateTime<Utc>>,
    pub links: Vec<EvidenceVerdict>,
}

impl EvidenceEvaluation {
    /// JSON-safe evidence payload for the API boundary.
    #[must_use]
    pub fn to_value(&self, entry: &EntrySnapshot) -> Value {
        let mut by_type: BTreeMap<String, usize> = BTreeMap::new();
        for verdict in &self.links {
            *by_type
                .entry(verdict.link.evidence_type.clone())
                .or_default() += 1;
        }
        json!({
            "entry_id": entry.entry_id,
            "revision": entry.current_revision,
            "status": entry.status.as_str(),
            "evidence_state": entry.evidence_state.as_str(),
            "evidence_epoch": entry.evidence_epoch,
            "security_level": entry.security_level.as_str(),
            "cloud_policy": entry.cloud_policy.as_str(),
            "strictest_security_level": self.security_level.as_str(),
            "strictest_cloud_policy": self.cloud_policy.as_str(),
            "evidence_count": self.link_count,
            "valid_count": self.valid_count,
            "stale_count": self.stale_count,
            "quarantined_count": self.quarantined_count,
            "by_type": by_type,
            "reasons": self.reasons.iter().map(|reason| json!({
                "code": reason.code,
                "count": reason.count,
            })).collect::<Vec<_>>(),
            "links": self.links.iter().map(EvidenceVerdict::to_value).collect::<Vec<_>>(),
        })
    }
}

/// Return the strictest security level (`private > normal`).
///
/// Unknown values and `secret` fail closed to `private`: entries and evidence
/// rows cannot store secret material, so a secret source is quarantined by the
/// caller instead of being written here.
#[must_use]
pub fn strictest_security_level<'a, I>(values: I) -> SecurityLevel
where
    I: IntoIterator<Item = &'a str>,
{
    let mut result = SecurityLevel::Normal;
    for value in values {
        if value != SecurityLevel::Normal.as_str() {
            result = SecurityLevel::Private;
        }
    }
    result
}

/// Return the strictest cloud policy (`local_only > cloud_allowed`).
///
/// Unknown values fail closed to `local_only`. An empty iterable is neutral
/// (`cloud_allowed`); callers must always include the entry's own policy.
#[must_use]
pub fn strictest_cloud_policy<'a, I>(values: I) -> CloudPolicy
where
    I: IntoIterator<Item = &'a str>,
{
    for value in values {
        if value != CloudPolicy::CloudAllowed.as_str() {
            return CloudPolicy::LocalOnly;
        }
    }
    CloudPolicy::CloudAllowed
}

/// Read/write `memory_evidence` and evaluate source freshness.
///
/// The store never changes an entry row itself; [`EvidenceStore::refresh`]
/// reports the entry's new evidence state/policy and tightens the link policies
/// in place, and the entry service applies the entry revision plus audit/outbox.
#[derive(Debug, Clone, Copy, Default)]
pub struct EvidenceStore;

impl EvidenceStore {
    /// Read one link.
    pub fn get(&self, conn: &Connection, evidence_id: &str) -> Result<Option<EvidenceLink>> {
        let canonical = canonical_uuid(evidence_id, "evidence_id")?;
        let row = conn
            .query_row(
                "SELECT * FROM memory_evidence WHERE id = ?1",
                [canonical.as_str()],
                raw_evidence_row,
            )
            .optional()
            .map_err(|error| storage_error("failed to read a memory evidence link", &error))?;
        match row {
            Some(raw) => raw.into_link().map(Some),
            None => Ok(None),
        }
    }

    /// List every link of one entry ordered by creation.
    pub fn list(&self, conn: &Connection, entry_id: &str) -> Result<Vec<EvidenceLink>> {
        let canonical = canonical_uuid(entry_id, "entry_id")?;
        let mut statement = conn
            .prepare(
                "SELECT * FROM memory_evidence WHERE entry_id = ?1 \
                 ORDER BY created_at, id",
            )
            .map_err(|error| storage_error("failed to prepare the evidence list", &error))?;
        let rows = statement
            .query_map([canonical.as_str()], raw_evidence_row)
            .map_err(|error| storage_error("failed to read memory evidence links", &error))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| storage_error("failed to decode memory evidence links", &error))?
            .into_iter()
            .map(RawEvidenceRow::into_link)
            .collect()
    }

    /// Return the existing link with exactly this source identity.
    pub fn find(
        &self,
        conn: &Connection,
        entry_id: &str,
        request: &EvidenceRequest<'_>,
    ) -> Result<Option<EvidenceLink>> {
        let entry_id = canonical_uuid(entry_id, "entry_id")?;
        let evidence_type = validate_evidence_type(request.evidence_type)?;
        let source = validate_source_shape(evidence_type, request)?;
        let row = conn
            .query_row(
                "SELECT * FROM memory_evidence WHERE entry_id = ?1 \
                 AND evidence_type = ?2 AND event_id IS ?3 AND item_id IS ?4 \
                 AND message_session_id IS ?5 AND message_sequence IS ?6 \
                 AND confirmation_revision IS ?7 AND source_revision IS ?8 \
                 AND source_hash IS ?9",
                params![
                    entry_id.as_str(),
                    evidence_type,
                    source.event_id,
                    source.item_id,
                    source.message_session_id,
                    source.message_sequence,
                    source.confirmation_revision.map(i64::from),
                    request.source_revision.map(i64::from),
                    request.source_hash.map(str::trim),
                ],
                raw_evidence_row,
            )
            .optional()
            .map_err(|error| storage_error("failed to look up a memory evidence link", &error))?;
        match row {
            Some(raw) => raw.into_link().map(Some),
            None => Ok(None),
        }
    }

    /// Count the links of one entry.
    pub fn count(&self, conn: &Connection, entry_id: &str) -> Result<usize> {
        let canonical = canonical_uuid(entry_id, "entry_id")?;
        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memory_evidence WHERE entry_id = ?1",
                [canonical.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| storage_error("failed to count memory evidence links", &error))?;
        usize::try_from(total).map_err(|_| corrupt("evidence_count"))
    }

    /// Return `(security_level, cloud_policy)` strictest over all links.
    pub fn strictest_policy(
        &self,
        conn: &Connection,
        entry_id: &str,
    ) -> Result<(SecurityLevel, CloudPolicy)> {
        let links = self.list(conn, entry_id)?;
        let security = strictest_security_level(
            links
                .iter()
                .map(|link| link.security_level.as_str())
                .collect::<Vec<_>>(),
        );
        let cloud = strictest_cloud_policy(
            links
                .iter()
                .map(|link| link.cloud_policy.as_str())
                .collect::<Vec<_>>(),
        );
        Ok((security, cloud))
    }

    /// Link exactly one source to an entry (idempotent per source identity).
    pub fn link(
        &self,
        conn: &Connection,
        entry_id: &str,
        request: &EvidenceRequest<'_>,
        now: DateTime<Utc>,
    ) -> Result<EvidenceLink> {
        Ok(self.link_with_status(conn, entry_id, request, now)?.0)
    }

    /// Like [`Self::link`] but also reports whether a new row was inserted.
    pub fn link_with_status(
        &self,
        conn: &Connection,
        entry_id: &str,
        request: &EvidenceRequest<'_>,
        now: DateTime<Utc>,
    ) -> Result<(EvidenceLink, bool)> {
        let now = truncate_micros(now);
        let entry_id = canonical_uuid(entry_id, "entry_id")?;
        let entry = conn
            .query_row(
                "SELECT security_level, cloud_policy FROM memory_entries WHERE id = ?1",
                [entry_id.as_str()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|error| storage_error("failed to read a memory entry policy", &error))?
            .ok_or_else(|| {
                IwError::new(ErrorCode::MemoryNotFound, "memory entry not found")
                    .with_detail("entry_id", entry_id.clone())
            })?;
        let entry_security = SecurityLevel::parse(&entry.0, "security_level")?;
        let entry_cloud = CloudPolicy::parse(&entry.1, "cloud_policy")?;
        let evidence_type = validate_evidence_type(request.evidence_type)?;
        let source = validate_source_shape(evidence_type, request)?;
        let revision = request.source_revision;
        if revision == Some(0) {
            return Err(IwError::validation(
                "source_revision",
                "source_revision must be a positive integer",
            ));
        }
        let source_hash = validate_optional_sha256(request.source_hash, "source_hash")?;
        if evidence_type == "item" {
            if revision.is_none() {
                return Err(IwError::new(
                    ErrorCode::MemoryInvalidQuery,
                    "item evidence requires an explicit source_revision",
                )
                .with_detail("field", "source_revision"));
            }
            if source_hash.is_none() {
                return Err(IwError::new(
                    ErrorCode::MemoryInvalidQuery,
                    "item evidence requires an explicit source_hash",
                )
                .with_detail("field", "source_hash"));
            }
        }
        let (source_security, source_cloud) = self.source_policy(conn, evidence_type, &source)?;
        let security_level = stricter_security(entry_security, source_security);
        let cloud_policy = stricter_cloud(entry_cloud, source_cloud);
        let existing = conn
            .query_row(
                "SELECT * FROM memory_evidence WHERE entry_id = ?1 \
                 AND evidence_type = ?2 AND event_id IS ?3 AND item_id IS ?4 \
                 AND message_session_id IS ?5 AND message_sequence IS ?6 \
                 AND confirmation_revision IS ?7 AND source_revision IS ?8 \
                 AND source_hash IS ?9",
                params![
                    entry_id.as_str(),
                    evidence_type,
                    source.event_id,
                    source.item_id,
                    source.message_session_id,
                    source.message_sequence,
                    source.confirmation_revision.map(i64::from),
                    revision.map(i64::from),
                    source_hash.as_deref(),
                ],
                raw_evidence_row,
            )
            .optional()
            .map_err(|error| storage_error("failed to look up a memory evidence link", &error))?;
        if let Some(raw) = existing {
            return Ok((raw.into_link()?, false));
        }
        let observed = request.observed_at.map(truncate_micros).unwrap_or(now);
        let evidence_id = Uuid::now_v7().to_string();
        conn.execute(
            "INSERT INTO memory_evidence(\
             id, entry_id, evidence_type, event_id, message_session_id, message_sequence, \
             item_id, confirmation_revision, source_revision, source_hash, observed_at, \
             created_at, security_level, cloud_policy\
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                evidence_id,
                entry_id.as_str(),
                evidence_type,
                source.event_id,
                source.message_session_id,
                source.message_sequence,
                source.item_id,
                source.confirmation_revision.map(i64::from),
                revision.map(i64::from),
                source_hash.as_deref(),
                ts_to_micros(observed),
                ts_to_micros(now),
                security_level.as_str(),
                cloud_policy.as_str(),
            ],
        )
        .map_err(|error| storage_error("failed to insert a memory evidence link", &error))?;
        let created = self
            .get(conn, &evidence_id)?
            .ok_or_else(|| corrupt("evidence_id"))?;
        Ok((created, true))
    }

    /// Delete one link; returns whether a row was removed.
    pub fn delete(&self, conn: &Connection, evidence_id: &str) -> Result<bool> {
        let canonical = canonical_uuid(evidence_id, "evidence_id")?;
        let changed = conn
            .execute(
                "DELETE FROM memory_evidence WHERE id = ?1",
                [canonical.as_str()],
            )
            .map_err(|error| storage_error("failed to delete a memory evidence link", &error))?;
        Ok(changed > 0)
    }

    /// Delete every link of one type for an entry (e.g. a withdrawn confirm).
    pub fn delete_type(
        &self,
        conn: &Connection,
        entry_id: &str,
        evidence_type: &str,
    ) -> Result<usize> {
        let canonical = canonical_uuid(entry_id, "entry_id")?;
        let evidence_type = validate_evidence_type(evidence_type)?;
        let changed = conn
            .execute(
                "DELETE FROM memory_evidence WHERE entry_id = ?1 AND evidence_type = ?2",
                params![canonical.as_str(), evidence_type],
            )
            .map_err(|error| storage_error("failed to delete memory evidence links", &error))?;
        Ok(changed)
    }

    /// Read-only freshness report (no writes; safe for DTO building).
    pub fn evaluate(&self, conn: &Connection, entry: &EntrySnapshot) -> Result<EvidenceEvaluation> {
        self.evaluate_inner(conn, entry, false)
    }

    /// Evaluate freshness and tighten the stored link policies in place.
    ///
    /// Callers must already be inside the write transaction that will apply the
    /// resulting entry revision.
    pub fn refresh(&self, conn: &Connection, entry: &EntrySnapshot) -> Result<EvidenceEvaluation> {
        self.evaluate_inner(conn, entry, true)
    }

    fn source_policy(
        &self,
        conn: &Connection,
        evidence_type: &str,
        source: &ValidatedSource,
    ) -> Result<(SecurityLevel, CloudPolicy)> {
        match evidence_type {
            "event" => {
                let event_id = source
                    .event_id
                    .as_deref()
                    .ok_or_else(|| corrupt("event_id"))?;
                let row = conn
                    .query_row(
                        "SELECT security_level, cloud_policy FROM memory_events WHERE id = ?1",
                        [event_id],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                    )
                    .optional()
                    .map_err(|error| storage_error("failed to read memory event policy", &error))?
                    .ok_or_else(|| {
                        IwError::new(ErrorCode::MemoryNotFound, "memory event not found")
                            .with_detail("event_id", event_id)
                    })?;
                Ok((
                    SecurityLevel::parse(&row.0, "security_level")?,
                    CloudPolicy::parse(&row.1, "cloud_policy")?,
                ))
            }
            "item" => {
                let item_id = source
                    .item_id
                    .as_deref()
                    .ok_or_else(|| corrupt("item_id"))?;
                let row = conn
                    .query_row(
                        "SELECT security_level, cloud_policy, deleted_at FROM items WHERE id = ?1",
                        [item_id],
                        |row| {
                            Ok((
                                row.get::<_, String>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, Option<i64>>(2)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|error| storage_error("failed to read item evidence policy", &error))?
                    .ok_or_else(|| {
                        IwError::new(ErrorCode::MemoryNotFound, "item not found")
                            .with_detail("item_id", item_id)
                    })?;
                if row.2.is_some() {
                    return Err(IwError::new(ErrorCode::MemoryNotFound, "item was deleted")
                        .with_detail("item_id", item_id));
                }
                let security = SecurityLevel::parse(&row.0, "security_level")?;
                if security == SecurityLevel::Secret {
                    return Err(IwError::new(
                        ErrorCode::MemorySourceChanged,
                        "a secret item cannot be used as evidence",
                    )
                    .with_detail("item_id", item_id));
                }
                Ok((security, CloudPolicy::parse(&row.1, "cloud_policy")?))
            }
            "message" => {
                let session = source
                    .message_session_id
                    .as_deref()
                    .ok_or_else(|| corrupt("message_session_id"))?;
                let sequence = source
                    .message_sequence
                    .ok_or_else(|| corrupt("message_sequence"))?;
                let found: Option<i64> = conn
                    .query_row(
                        "SELECT 1 FROM agent_messages WHERE session_id = ?1 AND sequence = ?2",
                        params![session, sequence],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|error| {
                        storage_error("failed to read agent message evidence", &error)
                    })?;
                if found.is_none() {
                    return Err(
                        IwError::new(ErrorCode::MemoryNotFound, "agent message not found")
                            .with_detail("message_session_id", session)
                            .with_detail("message_sequence", sequence),
                    );
                }
                Ok((SecurityLevel::Private, CloudPolicy::LocalOnly))
            }
            // user_confirmation adds no restriction beyond the entry's own policy.
            "user_confirmation" => Ok((SecurityLevel::Normal, CloudPolicy::CloudAllowed)),
            _ => Err(corrupt("evidence_type")),
        }
    }

    fn evaluate_inner(
        &self,
        conn: &Connection,
        entry: &EntrySnapshot,
        apply_policy: bool,
    ) -> Result<EvidenceEvaluation> {
        let links = self.list(conn, &entry.entry_id)?;
        let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
        let mut valid = 0;
        let mut stale = 0;
        let mut quarantined = 0;
        let mut policy_changes = 0;
        let mut latest: Option<DateTime<Utc>> = None;
        let mut inspected = Vec::with_capacity(links.len());
        let mut security_values = vec![entry.security_level.as_str()];
        let mut cloud_values = vec![entry.cloud_policy.as_str()];
        for link in links {
            let verdict = self.source_verdict(conn, entry, link)?;
            let mut level = verdict.security_level;
            let mut cloud = verdict.cloud_policy;
            let tightened_level = stricter_security(link_security(&verdict.link), level);
            let tightened_cloud = stricter_cloud(link_cloud(&verdict.link), cloud);
            if tightened_level != link_security(&verdict.link)
                || tightened_cloud != link_cloud(&verdict.link)
            {
                if apply_policy {
                    conn.execute(
                        "UPDATE memory_evidence SET security_level = ?1, cloud_policy = ?2 \
                         WHERE id = ?3",
                        params![
                            tightened_level.as_str(),
                            tightened_cloud.as_str(),
                            verdict.link.evidence_id.as_str(),
                        ],
                    )
                    .map_err(|error| {
                        storage_error("failed to tighten memory evidence policy", &error)
                    })?;
                }
                policy_changes += 1;
            }
            level = tightened_level;
            cloud = tightened_cloud;
            if verdict.quarantined {
                quarantined += 1;
                level = SecurityLevel::Private;
                cloud = CloudPolicy::LocalOnly;
            }
            security_values.push(level.as_str());
            cloud_values.push(cloud.as_str());
            if verdict.valid {
                valid += 1;
                let stamp = verdict.link.observed_at.unwrap_or(verdict.link.created_at);
                if latest.is_none_or(|current| stamp > current) {
                    latest = Some(stamp);
                }
            } else {
                stale += 1;
                if let Some(reason) = &verdict.reason {
                    *reasons.entry(reason.clone()).or_default() += 1;
                }
            }
            inspected.push(EvidenceVerdict {
                link: verdict.link,
                valid: verdict.valid,
                reason: verdict.reason,
                quarantined: verdict.quarantined,
                security_level: level,
                cloud_policy: cloud,
            });
        }
        let state = if inspected.is_empty() {
            reasons.insert("no_evidence".to_owned(), 1);
            MemoryEvidenceState::Missing
        } else if quarantined > 0 {
            MemoryEvidenceState::Quarantined
        } else if stale > 0 {
            MemoryEvidenceState::Stale
        } else {
            MemoryEvidenceState::Supported
        };
        let source_changes = reasons
            .iter()
            .filter(|(code, _)| SOURCE_CHANGE_REASONS.contains(&code.as_str()))
            .map(|(_, count)| count)
            .sum();
        Ok(EvidenceEvaluation {
            state,
            security_level: strictest_security_level(security_values),
            cloud_policy: strictest_cloud_policy(cloud_values),
            reasons: reasons
                .into_iter()
                .map(|(code, count)| EvidenceReason { code, count })
                .collect(),
            link_count: inspected.len(),
            valid_count: valid,
            stale_count: stale,
            quarantined_count: quarantined,
            source_changes,
            policy_changes,
            last_evidence_at: latest,
            links: inspected,
        })
    }

    fn source_verdict(
        &self,
        conn: &Connection,
        entry: &EntrySnapshot,
        link: EvidenceLink,
    ) -> Result<EvidenceVerdict> {
        let mut verdict = EvidenceVerdict {
            valid: true,
            reason: None,
            quarantined: false,
            security_level: link.security_level,
            cloud_policy: link.cloud_policy,
            link,
        };
        match verdict.link.evidence_type.as_str() {
            "event" => {
                let event_id = verdict
                    .link
                    .event_id
                    .clone()
                    .ok_or_else(|| corrupt("event_id"))?;
                let row = conn
                    .query_row(
                        "SELECT security_level, cloud_policy FROM memory_events WHERE id = ?1",
                        [event_id.as_str()],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                    )
                    .optional()
                    .map_err(|error| storage_error("failed to read memory event policy", &error))?;
                let Some((security, cloud)) = row else {
                    return Ok(invalid(verdict, "source_deleted"));
                };
                verdict.security_level = SecurityLevel::parse(&security, "security_level")?;
                verdict.cloud_policy = CloudPolicy::parse(&cloud, "cloud_policy")?;
            }
            "item" => {
                let item_id = verdict
                    .link
                    .item_id
                    .clone()
                    .ok_or_else(|| corrupt("item_id"))?;
                let row = conn
                    .query_row(
                        "SELECT security_level, cloud_policy, current_revision, deleted_at \
                         FROM items WHERE id = ?1",
                        [item_id.as_str()],
                        |row| {
                            Ok((
                                row.get::<_, String>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, i64>(2)?,
                                row.get::<_, Option<i64>>(3)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|error| {
                        storage_error("failed to read item evidence policy", &error)
                    })?;
                let Some((security, cloud, current_revision, deleted_at)) = row else {
                    return Ok(invalid(verdict, "source_deleted"));
                };
                if deleted_at.is_some() {
                    return Ok(invalid(verdict, "source_deleted"));
                }
                if security == SecurityLevel::Secret.as_str() {
                    let mut quarantined = invalid(verdict, "security_escalated");
                    quarantined.quarantined = true;
                    quarantined.security_level = SecurityLevel::Private;
                    quarantined.cloud_policy = CloudPolicy::LocalOnly;
                    return Ok(quarantined);
                }
                verdict.security_level = SecurityLevel::parse(&security, "security_level")?;
                verdict.cloud_policy = CloudPolicy::parse(&cloud, "cloud_policy")?;
                if verdict
                    .link
                    .source_revision
                    .map(i64::from)
                    .filter(|revision| *revision == current_revision)
                    .is_none()
                {
                    return Ok(invalid(verdict, "source_changed"));
                }
                if let Some(source_hash) = verdict.link.source_hash.as_deref() {
                    let document_hash: Option<String> = conn
                        .query_row(
                            "SELECT content_hash FROM documents \
                             WHERE item_id = ?1 AND revision = ?2",
                            params![
                                item_id.as_str(),
                                verdict.link.source_revision.map(i64::from),
                            ],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(|error| {
                            storage_error("failed to read a document evidence hash", &error)
                        })?;
                    if document_hash.is_some_and(|hash| hash != source_hash) {
                        return Ok(invalid(verdict, "source_changed"));
                    }
                }
            }
            "message" => {
                let session = verdict
                    .link
                    .message_session_id
                    .clone()
                    .ok_or_else(|| corrupt("message_session_id"))?;
                let sequence = verdict
                    .link
                    .message_sequence
                    .ok_or_else(|| corrupt("message_sequence"))?;
                let found: Option<i64> = conn
                    .query_row(
                        "SELECT 1 FROM agent_messages WHERE session_id = ?1 AND sequence = ?2",
                        params![session.as_str(), sequence],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|error| {
                        storage_error("failed to read agent message evidence", &error)
                    })?;
                if found.is_none() {
                    return Ok(invalid(verdict, "source_deleted"));
                }
            }
            "user_confirmation" => {
                if !entry.confirmation_is_valid()
                    || verdict.link.confirmation_revision != entry.confirmed_revision
                {
                    return Ok(invalid(verdict, "confirmation_stale"));
                }
            }
            _ => return Err(corrupt("evidence_type")),
        }
        Ok(verdict)
    }
}

fn link_security(link: &EvidenceLink) -> SecurityLevel {
    link.security_level
}

fn link_cloud(link: &EvidenceLink) -> CloudPolicy {
    link.cloud_policy
}

fn stricter_security(left: SecurityLevel, right: SecurityLevel) -> SecurityLevel {
    if left == SecurityLevel::Private || right == SecurityLevel::Private {
        SecurityLevel::Private
    } else {
        SecurityLevel::Normal
    }
}

fn stricter_cloud(left: CloudPolicy, right: CloudPolicy) -> CloudPolicy {
    if left == CloudPolicy::LocalOnly || right == CloudPolicy::LocalOnly {
        CloudPolicy::LocalOnly
    } else {
        CloudPolicy::CloudAllowed
    }
}

fn invalid(mut verdict: EvidenceVerdict, reason: &str) -> EvidenceVerdict {
    verdict.valid = false;
    verdict.reason = Some(reason.to_owned());
    verdict
}

#[derive(Debug)]
struct ValidatedSource {
    event_id: Option<String>,
    message_session_id: Option<String>,
    message_sequence: Option<i64>,
    item_id: Option<String>,
    confirmation_revision: Option<u32>,
}

fn validate_evidence_type(evidence_type: &str) -> Result<&str> {
    let cleaned = evidence_type.trim();
    if !EVIDENCE_TYPES.contains(&cleaned) {
        return Err(IwError::validation(
            "evidence_type",
            "unsupported memory evidence type",
        ));
    }
    Ok(cleaned)
}

fn validate_source_shape(
    evidence_type: &str,
    request: &EvidenceRequest<'_>,
) -> Result<ValidatedSource> {
    let allowed: &[&str] = match evidence_type {
        "event" => &["event_id"],
        "message" => &["message_session_id", "message_sequence"],
        "item" => &["item_id"],
        "user_confirmation" => &["confirmation_revision"],
        _ => return Err(corrupt("evidence_type")),
    };
    let provided = [
        ("event_id", request.event_id.is_some()),
        ("message_session_id", request.message_session_id.is_some()),
        ("message_sequence", request.message_sequence.is_some()),
        ("item_id", request.item_id.is_some()),
        (
            "confirmation_revision",
            request.confirmation_revision.is_some(),
        ),
    ];
    if let Some((field, _)) = provided
        .iter()
        .find(|(field, present)| *present && !allowed.contains(field))
    {
        return Err(IwError::new(
            ErrorCode::MemoryInvalidQuery,
            "an evidence link accepts exactly one source",
        )
        .with_detail("field", *field)
        .with_detail("evidence_type", evidence_type));
    }
    if let Some((field, _)) = provided
        .iter()
        .find(|(field, present)| !*present && allowed.contains(field))
    {
        return Err(IwError::new(
            ErrorCode::MemoryInvalidQuery,
            "evidence source is incomplete",
        )
        .with_detail("field", *field)
        .with_detail("evidence_type", evidence_type));
    }
    let event_id = request
        .event_id
        .map(|value| canonical_uuid(value, "event_id"))
        .transpose()?;
    let item_id = request
        .item_id
        .map(|value| canonical_uuid(value, "item_id"))
        .transpose()?;
    let message_session_id = match request.message_session_id {
        None => None,
        Some(value) => {
            let cleaned = value.trim();
            if cleaned.is_empty() || cleaned.chars().count() > 200 {
                return Err(IwError::validation(
                    "message_session_id",
                    "message_session_id must be 1-200 characters",
                ));
            }
            Some(cleaned.to_owned())
        }
    };
    if request
        .message_sequence
        .is_some_and(|sequence| sequence < 0)
    {
        return Err(IwError::validation(
            "message_sequence",
            "message_sequence must be a non-negative integer",
        ));
    }
    if request.confirmation_revision == Some(0) {
        return Err(IwError::validation(
            "confirmation_revision",
            "confirmation_revision must be a positive integer",
        ));
    }
    Ok(ValidatedSource {
        event_id,
        message_session_id,
        message_sequence: request.message_sequence,
        item_id,
        confirmation_revision: request.confirmation_revision,
    })
}

fn validate_optional_sha256(value: Option<&str>, field: &str) -> Result<Option<String>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let cleaned = raw.trim();
    if cleaned.len() != 64
        || !cleaned
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(IwError::validation(
            field,
            format!("{field} must be a SHA-256 hex digest"),
        ));
    }
    Ok(Some(cleaned.to_owned()))
}

fn canonical_uuid(value: &str, field: &str) -> Result<String> {
    use iw_domain::validate::parse_uuid;
    parse_uuid(value.trim(), field).map(|uuid| uuid.to_string())
}

fn corrupt(field: &str) -> IwError {
    IwError::internal(format!("memory evidence row has an invalid {field} field"))
        .with_detail("field", field)
}

fn storage_error(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}

struct RawEvidenceRow {
    id: String,
    entry_id: String,
    evidence_type: String,
    event_id: Option<String>,
    message_session_id: Option<String>,
    message_sequence: Option<i64>,
    item_id: Option<String>,
    confirmation_revision: Option<i64>,
    source_revision: Option<i64>,
    source_hash: Option<String>,
    observed_at: Option<i64>,
    created_at: i64,
    security_level: String,
    cloud_policy: String,
}

fn raw_evidence_row(row: &Row<'_>) -> rusqlite::Result<RawEvidenceRow> {
    Ok(RawEvidenceRow {
        id: row.get(0)?,
        entry_id: row.get(1)?,
        evidence_type: row.get(2)?,
        event_id: row.get(3)?,
        message_session_id: row.get(4)?,
        message_sequence: row.get(5)?,
        item_id: row.get(6)?,
        confirmation_revision: row.get(7)?,
        source_revision: row.get(8)?,
        source_hash: row.get(9)?,
        observed_at: row.get(10)?,
        created_at: row.get(11)?,
        security_level: row.get(12)?,
        cloud_policy: row.get(13)?,
    })
}

impl RawEvidenceRow {
    fn into_link(self) -> Result<EvidenceLink> {
        Ok(EvidenceLink {
            evidence_id: self.id,
            entry_id: self.entry_id,
            evidence_type: self.evidence_type,
            event_id: self.event_id,
            message_session_id: self.message_session_id,
            message_sequence: self.message_sequence,
            item_id: self.item_id,
            confirmation_revision: self
                .confirmation_revision
                .and_then(|value| u32::try_from(value).ok()),
            source_revision: self
                .source_revision
                .and_then(|value| u32::try_from(value).ok()),
            source_hash: self.source_hash,
            observed_at: ts_from_micros_opt(self.observed_at)?,
            created_at: ts_from_micros(self.created_at)?,
            security_level: SecurityLevel::parse(&self.security_level, "security_level")?,
            cloud_policy: CloudPolicy::parse(&self.cloud_policy, "cloud_policy")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strictest_policy_fails_closed() {
        assert_eq!(
            strictest_security_level(["normal", "private"]),
            SecurityLevel::Private
        );
        assert_eq!(
            strictest_security_level(["normal", "mystery"]),
            SecurityLevel::Private
        );
        assert_eq!(strictest_security_level(["secret"]), SecurityLevel::Private);
        assert_eq!(
            strictest_cloud_policy(["cloud_allowed", "mystery"]),
            CloudPolicy::LocalOnly
        );
        assert_eq!(
            strictest_cloud_policy(["cloud_allowed"]),
            CloudPolicy::CloudAllowed
        );
        assert_eq!(
            strictest_cloud_policy(std::iter::empty()),
            CloudPolicy::CloudAllowed
        );
    }

    #[test]
    fn single_source_shape_is_enforced() {
        let mut request = EvidenceRequest::new("event");
        request.event_id = Some("123e4567-e89b-42d3-a456-426614174000");
        request.item_id = Some("123e4567-e89b-42d3-a456-426614174001");
        let error = validate_source_shape("event", &request).expect_err("two sources");
        assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
        assert_eq!(
            error.details().get("field").and_then(Value::as_str),
            Some("item_id")
        );
        let request = EvidenceRequest::new("item");
        let error = validate_source_shape("item", &request).expect_err("missing source");
        assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    }
}
