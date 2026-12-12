//! Bounded, permission-filtered automatic memory context for the Agent.
//!
//! Only entries that satisfy **all** conditions of design §10.2 are injected:
//!
//! 1. `status=active` **and** the entry is a trusted user-authored assertion, has
//!    a confirmation that still binds the current revision/content hash/evidence
//!    epoch, or is a deterministically promoted derived demand with supported
//!    evidence. `pinned` alone never satisfies this rule.
//! 2. the entry is structurally relevant to the current explicit intent/subject
//!    (an entry without an intent or subject is global and stays relevant).
//! 3. a derived entry needs `evidence_state=supported`; `stale`/`quarantined`
//!    evidence is never injected.
//! 4. the reader's audience is allowed: `cloud` only accepts
//!    `security_level=normal` + explicit `cloud_policy=cloud_allowed`; unknown
//!    policy values fail closed.
//! 5. no effective suppression / reject / un-reviewed source deletion: the
//!    `active` query already excludes rejected/archived entries, and `missing`
//!    evidence on a derived entry excludes it.
//! 6. free-text questions never become subjects; relevance is expressed only by
//!    the explicit intent and structured filters.
//!
//! The result is bounded twice: at most `settings.max_context_entries` entries
//! (default 6) and at most `settings.max_context_chars` Unicode code points
//! (default 2000); call parameters may only tighten those budgets. A single
//! excerpt is at most [`MAX_EXCERPT_CHARS`] code points and always starts with
//! the title. Candidates, unconfirmed model preferences and raw behaviour logs
//! are never injected -- this module reads `memory_entries` only.
//!
//! When a suppression row exists but the signing key cannot be verified, the
//! builder **fails closed**: it injects nothing and reports
//! `coverage=partial(suppression_unchecked)` instead of risking a forgotten
//! semantic.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::types::Value as SqlValue;
use rusqlite::{params_from_iter, Connection};
use serde::Serialize;
use serde_json::Value;

use inflow_domain::enums::{ActorKind, CloudPolicy, SecurityLevel};
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::db::storage_error;

use crate::composition::{CoverageDto, CoverageReasonDto};
use crate::contracts::{
    encode_ref, normalize_subject_filters, MemoryAudience, MemoryEvidenceState, MemoryIntent,
    MemoryKind, MemoryStatus, CONTEXT_ALGORITHM_VERSION, ENTRY_ALGORITHM_VERSION,
    SUPPRESSION_ALGORITHM_VERSION,
};
use crate::entry_store::{EntrySnapshot, EntryStore};
use crate::events::SuppressionKey;
use crate::settings::MemorySettings;
use crate::suppression::{identity_semantic_key, SuppressionIdentity};
use crate::suppression_key::{compute_signature, verification_key, verify_stored_suppressions};

/// Maximum length of one injected excerpt (Unicode code points, ellipsis included).
pub const MAX_EXCERPT_CHARS: usize = 280;
/// Hard bound on how many active entries are scored per context build.
pub const CANDIDATE_POOL_LIMIT: usize = 500;
const MIN_BUDGET_SLICE: usize = 40;
const VISIBLE_SECURITY: [SecurityLevel; 2] = [SecurityLevel::Normal, SecurityLevel::Private];

/// One context build request.
#[derive(Debug, Clone)]
pub struct ContextQuery {
    /// Explicit intent filter; `None` means "no intent narrowing".
    pub intent: Option<MemoryIntent>,
    /// Explicit structured subject filters; empty means "no subject narrowing".
    pub subject: Vec<serde_json::Map<String, Value>>,
    /// Audience whose policy must allow every injected entry.
    pub audience: MemoryAudience,
    /// Per-call entry cap; may only tighten the configured budget.
    pub max_entries: Option<u32>,
    /// Per-call character cap; may only tighten the configured budget.
    pub max_chars: Option<u32>,
}

impl ContextQuery {
    /// Start with no intent/subject narrowing and the configured budgets.
    #[must_use]
    pub fn new(audience: MemoryAudience) -> Self {
        Self {
            intent: None,
            subject: Vec::new(),
            audience,
            max_entries: None,
            max_chars: None,
        }
    }
}

/// One injected memory excerpt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextEntryDto {
    pub entry_id: String,
    pub kind: String,
    pub title: String,
    pub excerpt: String,
    pub revision: u32,
    #[serde(rename = "ref")]
    pub reference: String,
    pub pinned: bool,
    pub user_confirmed: bool,
}

/// Result of one context build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextDto {
    pub entries: Vec<ContextEntryDto>,
    pub total_chars: usize,
    pub max_entries: u32,
    pub max_chars: u32,
    pub truncated: bool,
    pub audience: String,
    pub algorithm_version: String,
    pub coverage: CoverageDto,
}

/// Build the bounded, permission-filtered Agent memory context.
///
/// The builder never touches the database for anything except memory rows: it
/// reads `memory_entries` and `memory_suppressions`, and (only to verify a
/// suppression) the local key file under `data_dir`.
#[derive(Debug, Clone)]
pub struct ContextBuilder {
    data_dir: Option<PathBuf>,
}

impl ContextBuilder {
    /// Build with the application data directory, so suppressions can be
    /// verified.
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: Some(data_dir.into()),
        }
    }

    /// Build without a data directory: a non-empty suppression set then fails
    /// closed instead of risking injection of forgotten content.
    #[must_use]
    pub fn without_data_dir() -> Self {
        Self { data_dir: None }
    }

    /// The configured data directory, when any.
    #[must_use]
    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    /// Return the context payload for one Agent turn.
    ///
    /// # Errors
    ///
    /// `memory_invalid_query` for an out-of-range caller budget; storage errors
    /// for SQLite failures; suppression-key errors other than "missing" are
    /// propagated. A missing/unverifiable key (with stored suppressions) is the
    /// designed fail-closed path and returns empty partial coverage instead.
    pub fn build(
        &self,
        conn: &Connection,
        settings: &MemorySettings,
        query: &ContextQuery,
    ) -> Result<ContextDto> {
        settings.validate()?;
        let requested_subject = normalize_subject_filters(&query.subject)?;
        let effective_entries = tightened_limit(
            settings.max_context_entries,
            query.max_entries,
            "max_entries",
        )?;
        let effective_chars =
            tightened_limit(settings.max_context_chars, query.max_chars, "max_chars")?;
        let mut reasons: Vec<CoverageReasonDto> = Vec::new();

        let guard = match self.suppression_guard(conn)? {
            SuppressionGuard::Unavailable => {
                reasons.push(CoverageReasonDto {
                    code: "suppression_unchecked".to_owned(),
                    count: 1,
                });
                return Ok(result_payload(
                    Vec::new(),
                    0,
                    false,
                    effective_entries,
                    effective_chars,
                    query.audience,
                    reasons,
                ));
            }
            guard => guard,
        };

        let mut sql = String::from(
            "SELECT id FROM memory_entries WHERE status = 'active' \
             AND security_level IN ('normal', 'private')",
        );
        let mut values: Vec<SqlValue> = Vec::new();
        if let Some(intent) = query.intent {
            sql.push_str(" AND (intent IS NULL OR intent = ?)");
            values.push(SqlValue::Text(intent.as_str().to_owned()));
        }
        if query.audience == MemoryAudience::Cloud {
            sql.push_str(" AND cloud_policy = 'cloud_allowed' AND security_level = 'normal'");
        }
        sql.push_str(" ORDER BY pinned DESC, updated_at DESC, id DESC LIMIT ?");
        values.push(SqlValue::Integer(
            i64::try_from(CANDIDATE_POOL_LIMIT + 1).unwrap_or(i64::MAX),
        ));
        let ids = candidate_ids(conn, &sql, values)?;
        let overflow = ids.len() > CANDIDATE_POOL_LIMIT;
        if overflow {
            reasons.push(CoverageReasonDto {
                code: "candidate_limit".to_owned(),
                count: 1,
            });
        }

        let store = EntryStore;
        let mut candidates: Vec<(EntrySnapshot, bool)> = Vec::new();
        for entry_id in ids.iter().take(CANDIDATE_POOL_LIMIT) {
            let Some(entry) = store.get(conn, entry_id)? else {
                continue;
            };
            let confirmed = entry.confirmation_is_valid();
            if !eligible(
                &entry,
                confirmed,
                query.intent,
                &requested_subject,
                query.audience,
            )? {
                continue;
            }
            if suppressed(&guard, &entry)? {
                continue;
            }
            candidates.push((entry, confirmed));
        }
        candidates.sort_by_key(|(entry, confirmed)| {
            sort_key(entry, *confirmed, query.intent, &requested_subject)
        });

        let mut entries: Vec<ContextEntryDto> = Vec::new();
        let mut total_chars = 0_usize;
        let mut truncated = false;
        for (entry, confirmed) in candidates {
            if entries.len() >= usize::try_from(effective_entries).unwrap_or(usize::MAX) {
                truncated = true;
                break;
            }
            let (mut excerpt, cut) = excerpt(&entry.title, &entry.content);
            truncated = truncated || cut;
            let remaining = usize::try_from(effective_chars)
                .unwrap_or(usize::MAX)
                .saturating_sub(total_chars);
            if remaining == 0 {
                truncated = true;
                break;
            }
            let excerpt_chars = excerpt.chars().count();
            if excerpt_chars > remaining {
                if remaining < MIN_BUDGET_SLICE {
                    truncated = true;
                    break;
                }
                excerpt = format!(
                    "{}…",
                    excerpt
                        .chars()
                        .take(remaining.saturating_sub(1))
                        .collect::<String>()
                );
                truncated = true;
            }
            let reference = encode_ref(&crate::contracts::MemoryRef {
                entry_id: parse_entry_id(&entry.entry_id)?,
                revision: entry.current_revision,
                content_hash: entry.content_hash.clone(),
                algorithm_version: entry
                    .algorithm_version
                    .clone()
                    .unwrap_or_else(|| ENTRY_ALGORITHM_VERSION.to_owned()),
            })?;
            total_chars += excerpt.chars().count();
            entries.push(ContextEntryDto {
                entry_id: entry.entry_id,
                kind: entry.kind.as_str().to_owned(),
                title: entry.title,
                excerpt,
                revision: entry.current_revision,
                reference,
                pinned: entry.pinned,
                user_confirmed: confirmed,
            });
        }
        Ok(result_payload(
            entries,
            total_chars,
            truncated,
            effective_entries,
            effective_chars,
            query.audience,
            reasons,
        ))
    }

    fn suppression_guard(&self, conn: &Connection) -> Result<SuppressionGuard> {
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM memory_suppressions", [], |row| {
                row.get(0)
            })
            .map_err(|error| storage_error("failed to read memory suppressions", &error))?;
        if total == 0 {
            return Ok(SuppressionGuard::Empty);
        }
        let Some(data_dir) = &self.data_dir else {
            return Ok(SuppressionGuard::Unavailable);
        };
        let key = match verification_key(data_dir) {
            Ok(key) => key,
            Err(error) if error.code() == ErrorCode::MemorySuppressionKeyMissing => {
                return Ok(SuppressionGuard::Unavailable);
            }
            Err(error) => return Err(error),
        };
        if let Err(error) = verify_stored_suppressions(conn, &key) {
            if error.code() == ErrorCode::MemorySuppressionKeyMissing {
                return Ok(SuppressionGuard::Unavailable);
            }
            return Err(error);
        }
        let signatures = suppression_signatures(conn)?;
        Ok(SuppressionGuard::Active { key, signatures })
    }
}

enum SuppressionGuard {
    /// No suppression row exists: nothing can match.
    Empty,
    /// The signing key is missing/unverifiable: inject nothing.
    Unavailable,
    /// Every stored suppression can be verified with this key.
    Active {
        key: SuppressionKey,
        signatures: HashSet<String>,
    },
}

fn suppressed(guard: &SuppressionGuard, entry: &EntrySnapshot) -> Result<bool> {
    let SuppressionGuard::Active { key, signatures } = guard else {
        return Ok(false);
    };
    let identity = SuppressionIdentity::for_entry(entry)?;
    let semantic_key = identity_semantic_key(&identity)?;
    let signature = compute_signature(
        key.bytes(),
        identity.kind,
        identity.intent,
        &identity.subject_json,
        &semantic_key,
        SUPPRESSION_ALGORITHM_VERSION,
    )?;
    // A demand suppression signs `(intent, subject)`, which the identity above
    // already canonicalises.
    Ok(signatures.contains(&signature))
}

fn suppression_signatures(conn: &Connection) -> Result<HashSet<String>> {
    let mut statement = conn
        .prepare("SELECT signature FROM memory_suppressions")
        .map_err(|error| storage_error("failed to read memory suppressions", &error))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| storage_error("failed to read memory suppressions", &error))?;
    let mut signatures = HashSet::new();
    for row in rows {
        signatures.insert(
            row.map_err(|error| storage_error("failed to decode a memory suppression", &error))?,
        );
    }
    Ok(signatures)
}

fn candidate_ids(conn: &Connection, sql: &str, values: Vec<SqlValue>) -> Result<Vec<String>> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage_error("failed to prepare the context candidate query", &error))?;
    let rows = statement
        .query_map(params_from_iter(values.iter()), |row| {
            row.get::<_, String>(0)
        })
        .map_err(|error| storage_error("failed to read context candidates", &error))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| storage_error("failed to decode context candidates", &error))?;
    Ok(rows)
}

fn eligible(
    entry: &EntrySnapshot,
    confirmed: bool,
    intent: Option<MemoryIntent>,
    subject: &[serde_json::Map<String, Value>],
    audience: MemoryAudience,
) -> Result<bool> {
    if entry.status != MemoryStatus::Active {
        return Ok(false);
    }
    if !VISIBLE_SECURITY.contains(&entry.security_level) {
        return Ok(false);
    }
    if audience == MemoryAudience::Cloud
        && (entry.cloud_policy != CloudPolicy::CloudAllowed
            || entry.security_level != SecurityLevel::Normal)
    {
        return Ok(false);
    }
    // Rule 1: active + trustworthy provenance. A derived entry only counts as
    // trustworthy when deterministic promotion is backed by supported evidence
    // (rule 3 checks the evidence itself).
    let trusted_original =
        !entry.is_derived && entry.origin == ActorKind::User && entry.kind == MemoryKind::Note;
    let derived_supported = entry.is_derived
        && entry.kind == MemoryKind::Demand
        && entry.origin == ActorKind::Rule
        && entry.evidence_state == MemoryEvidenceState::Supported;
    if !(trusted_original || confirmed || derived_supported) {
        return Ok(false);
    }
    // Rule 3: derived entries need supported evidence; stale/quarantined
    // evidence never qualifies (a trusted user note may be missing evidence).
    if entry.is_derived && entry.evidence_state != MemoryEvidenceState::Supported {
        return Ok(false);
    }
    if matches!(
        entry.evidence_state,
        MemoryEvidenceState::Stale | MemoryEvidenceState::Quarantined
    ) {
        return Ok(false);
    }
    // Rule 2: structural relevance from the explicit request only.
    if intent.is_some_and(|requested| entry.intent.is_some_and(|value| value != requested)) {
        return Ok(false);
    }
    if !subject.is_empty() && !subject_relevant(entry, subject)? {
        return Ok(false);
    }
    Ok(true)
}

fn subject_relevant(
    entry: &EntrySnapshot,
    requested: &[serde_json::Map<String, Value>],
) -> Result<bool> {
    let entry_filters = entry.subject_filters()?;
    if entry_filters.is_empty() {
        return Ok(true);
    }
    let entry_pairs: HashSet<(String, String)> =
        entry_filters.iter().filter_map(filter_pair).collect();
    Ok(requested
        .iter()
        .filter_map(filter_pair)
        .any(|pair| entry_pairs.contains(&pair)))
}

fn filter_pair(filter: &serde_json::Map<String, Value>) -> Option<(String, String)> {
    let kind = filter.get("type")?.as_str()?.to_owned();
    let value = filter.get("value")?.as_str()?.to_owned();
    Some((kind, value))
}

fn sort_key(
    entry: &EntrySnapshot,
    confirmed: bool,
    intent: Option<MemoryIntent>,
    subject: &[serde_json::Map<String, Value>],
) -> (u8, u8, i64, i64, i64, String) {
    let mut relevance = 0_i64;
    if intent.is_some() && entry.intent == intent {
        relevance += 2;
    }
    if !subject.is_empty() && subject_relevant(entry, subject).unwrap_or(false) {
        relevance += 1;
    }
    let freshness = entry.last_evidence_at.unwrap_or(entry.updated_at);
    (
        u8::from(!entry.pinned),
        u8::from(!confirmed),
        -relevance,
        -freshness.timestamp_micros(),
        -entry.updated_at.timestamp_micros(),
        entry.entry_id.clone(),
    )
}

fn excerpt(title: &str, content: &str) -> (String, bool) {
    let text = if content.is_empty() {
        title.to_owned()
    } else {
        format!("{title}\n{content}")
    };
    if text.chars().count() <= MAX_EXCERPT_CHARS {
        return (text, false);
    }
    let mut truncated: String = text.chars().take(MAX_EXCERPT_CHARS - 1).collect();
    truncated.push('…');
    (truncated, true)
}

fn tightened_limit(configured: u32, requested: Option<u32>, field: &str) -> Result<u32> {
    let Some(value) = requested else {
        return Ok(configured);
    };
    if value == 0 {
        return Err(IwError::new(
            ErrorCode::MemoryInvalidQuery,
            format!("{field} must be a positive integer"),
        )
        .with_detail("field", field.to_owned()));
    }
    Ok(value.min(configured))
}

fn result_payload(
    entries: Vec<ContextEntryDto>,
    total_chars: usize,
    truncated: bool,
    max_entries: u32,
    max_chars: u32,
    audience: MemoryAudience,
    reasons: Vec<CoverageReasonDto>,
) -> ContextDto {
    ContextDto {
        entries,
        total_chars,
        max_entries,
        max_chars,
        truncated,
        audience: audience.as_str().to_owned(),
        algorithm_version: CONTEXT_ALGORITHM_VERSION.to_owned(),
        coverage: CoverageDto {
            state: if reasons.is_empty() {
                "full"
            } else {
                "partial"
            }
            .to_owned(),
            unknown_count: 0,
            stale: false,
            reasons,
        },
    }
}

fn parse_entry_id(value: &str) -> Result<inflow_domain::ids::MemoryEntryId> {
    inflow_domain::ids::MemoryEntryId::parse(value, "entry_id")
}
