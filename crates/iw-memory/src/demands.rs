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

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use iw_domain::enums::{ActorKind, CloudPolicy, SecurityLevel};
use iw_domain::models::JsonMap;
use iw_domain::{ErrorCode, IwError, Result};
use iw_storage::db::{ts_from_micros, ts_from_micros_opt, ts_to_micros};

use crate::contracts::{
    canonical_json, entry_content_hash, normalize_subject_filters, sha256_hex, subject_json,
    MemoryEventType, MemoryEvidenceState, MemoryFeedbackAction, MemoryIntent, MemoryKind,
    MemoryStatus, DEMAND_ALGORITHM_VERSION, MAX_MEMORY_TITLE_CHARS, SUPPRESSION_ALGORITHM_VERSION,
};
use crate::events::{load_or_create_suppression_key, observation_started_at, read_suppression_key};
use crate::outbox::{storage_error, MemoryOutbox, OutboxAppend, PROJECTION_DEMANDS};
use crate::settings::MemorySettings;
use crate::timezones::{
    format_utc_micros, local_day, previous_window_bounds, resolve_time_zone, truncate_micros,
    window_bounds, MemoryTimeZone,
};

/// The three fixed rolling windows; one row exists per `(entry, window)`.
pub const DEMAND_WINDOWS: [u32; 3] = [7, 30, 90];
/// Default page size for [`DemandProjector::list_demands`].
pub const DEFAULT_DEMAND_LIMIT: u32 = 50;
/// Largest accepted page size for [`DemandProjector::list_demands`].
pub const MAX_DEMAND_LIMIT: u32 = 200;
/// Largest accepted batch size for refresh/apply calls.
pub const MAX_REFRESH_LIMIT: u32 = 1000;
/// The only persisted backfill status written by this projector.
pub const DEMAND_BACKFILL_STATUS_NONE: &str = "none";

/// Read-only `activity_state` labels shared with the Python projection.
pub const ACTIVITY_ACTIVE: &str = "active";
pub const ACTIVITY_CANDIDATE: &str = "candidate";
pub const ACTIVITY_ARCHIVED: &str = "archived";
pub const ACTIVITY_REJECTED: &str = "rejected";
pub const ACTIVITY_STALE: &str = "stale";
pub const ACTIVITY_CONFIRMED_ASSERTION: &str = "confirmed_assertion";
pub const ACTIVITY_SUPPRESSED: &str = "suppressed";

/// Semantic revision reasons written by the projector (`actor="rule"`).
pub const REASON_PROMOTION: &str = "promotion";
pub const REASON_DEMOTE: &str = "demote";
pub const REASON_ARCHIVE: &str = "archive";
pub const REASON_REVIVE: &str = "revive";

const KIND_DEMAND: &str = "demand";
const OPEN_EVENT: &str = "open";
const MICROS_PER_DAY: f64 = 86_400_000_000.0;

/// Subject types accepted from already-normalised explicit filters.
const SUBJECT_TYPES: [&str; 11] = [
    "item",
    "primary_type",
    "category",
    "tag",
    "source",
    "source_kind",
    "source_app",
    "storage_mode",
    "mime_type",
    "global",
    "unknown",
];

/// Audit operations this projector is allowed to write.
const AUDIT_OPERATIONS: [&str; 7] = [
    "entry_create",
    "entry_update",
    "entry_confirm",
    "entry_reject",
    "entry_pin",
    "entry_unpin",
    "rebuild",
];

const ENTRY_COLUMNS: &str = "id, kind, status, origin, is_derived, title, content, intent, \
     subject_json, subject_hash, security_level, cloud_policy, pinned, user_confirmed_at, \
     confirmed_revision, confirmed_content_hash, confirmed_evidence_epoch, current_revision, \
     content_hash, algorithm_version, evidence_state, evidence_epoch, last_evidence_at, \
     last_activity_at, created_at, updated_at";

const DEMAND_COLUMNS: &str = "entry_id, window_days, raw_event_count, qualified_count, \
     active_days, distinct_sessions, retained_window_first, retained_window_last, \
     previous_qualified_count, delta, decayed_score, half_life_days, window_start, window_end, \
     time_zone, as_of, observation_started_at, backfill_status, window_coverage, \
     algorithm_version, event_watermark, settings_hash";

const DEMAND_UPSERT_SQL: &str = "INSERT INTO memory_demands(entry_id, window_days, \
     raw_event_count, qualified_count, active_days, distinct_sessions, retained_window_first, \
     retained_window_last, previous_qualified_count, delta, decayed_score, half_life_days, \
     window_start, window_end, time_zone, as_of, observation_started_at, backfill_status, \
     window_coverage, algorithm_version, event_watermark, settings_hash, updated_at) VALUES (\
     ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, \
     ?20, ?21, ?22, ?23) ON CONFLICT(entry_id, window_days) DO UPDATE SET \
     raw_event_count = excluded.raw_event_count, \
     qualified_count = excluded.qualified_count, \
     active_days = excluded.active_days, \
     distinct_sessions = excluded.distinct_sessions, \
     retained_window_first = excluded.retained_window_first, \
     retained_window_last = excluded.retained_window_last, \
     previous_qualified_count = excluded.previous_qualified_count, \
     delta = excluded.delta, decayed_score = excluded.decayed_score, \
     half_life_days = excluded.half_life_days, window_start = excluded.window_start, \
     window_end = excluded.window_end, time_zone = excluded.time_zone, \
     as_of = excluded.as_of, observation_started_at = excluded.observation_started_at, \
     backfill_status = excluded.backfill_status, window_coverage = excluded.window_coverage, \
     algorithm_version = excluded.algorithm_version, event_watermark = excluded.event_watermark, \
     settings_hash = excluded.settings_hash, updated_at = excluded.updated_at";

/// A trusted, already-normalised `(intent, subject)` demand identity.
///
/// The subject comes from explicit metadata filters (never free-text
/// inference); the canonical JSON and its SHA-256 are validated together so a
/// caller cannot bind a demand to a different identity than the one the events
/// are aggregated under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemandIdentity {
    pub intent: String,
    pub subject_type: String,
    pub subject_id: Option<String>,
    pub subject_json: String,
    pub subject_hash: String,
}

impl DemandIdentity {
    /// Validate and canonicalise one identity.
    pub fn new(
        intent: impl AsRef<str>,
        subject_type: impl AsRef<str>,
        subject_id: Option<&str>,
        subject_json: impl AsRef<str>,
        subject_hash: impl AsRef<str>,
    ) -> Result<Self> {
        let intent = MemoryIntent::parse(intent.as_ref())?.as_str().to_owned();
        let subject_type =
            clean_identifier(subject_type.as_ref(), "subject_type", 40)?.to_ascii_lowercase();
        if !SUBJECT_TYPES.contains(&subject_type.as_str()) {
            return Err(
                IwError::validation("subject_type", "unsupported memory subject type")
                    .with_detail("field", "subject_type"),
            );
        }
        let subject_id = match subject_id {
            None => None,
            Some(value) => Some(clean_identifier(value, "subject_id", 200)?),
        };
        let subject_json = canonical_subject_json(subject_json.as_ref())?;
        let provided = subject_hash.as_ref().trim().to_ascii_lowercase();
        if provided.len() != 64
            || !provided
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(IwError::validation(
                "subject_hash",
                "subject_hash must be a SHA-256 hex digest",
            )
            .with_detail("field", "subject_hash"));
        }
        if provided != sha256_hex(&subject_json) {
            return Err(IwError::validation(
                "subject_hash",
                "subject_hash does not match the canonical subject_json",
            )
            .with_detail("field", "subject_hash"));
        }
        Ok(Self {
            intent,
            subject_type,
            subject_id,
            subject_json,
            subject_hash: provided,
        })
    }
}

/// One `(entry, window_days)` rolling counter snapshot.
///
/// `computed=false` marks a read-only placeholder for a window that was never
/// projected; it is always `partial` coverage and is never written back.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DemandWindowDto {
    pub window_days: u32,
    pub raw_event_count: i64,
    pub qualified_count: i64,
    pub active_days: i64,
    pub distinct_sessions: i64,
    #[serde(serialize_with = "serialize_utc_micros_opt")]
    pub retained_window_first: Option<DateTime<Utc>>,
    #[serde(serialize_with = "serialize_utc_micros_opt")]
    pub retained_window_last: Option<DateTime<Utc>>,
    pub previous_qualified_count: i64,
    pub delta: i64,
    pub decayed_score: f64,
    pub half_life_days: u32,
    #[serde(serialize_with = "serialize_utc_micros")]
    pub window_start: DateTime<Utc>,
    #[serde(serialize_with = "serialize_utc_micros")]
    pub window_end: DateTime<Utc>,
    pub time_zone: String,
    #[serde(serialize_with = "serialize_utc_micros")]
    pub as_of: DateTime<Utc>,
    #[serde(serialize_with = "serialize_utc_micros_opt")]
    pub observation_started_at: Option<DateTime<Utc>>,
    pub backfill_status: String,
    pub window_coverage: String,
    pub algorithm_version: String,
    pub event_watermark: i64,
    pub settings_hash: String,
    #[serde(skip)]
    pub computed: bool,
}

impl DemandWindowDto {
    fn coverage_value(&self) -> String {
        self.window_coverage.clone()
    }
}

/// The shared demand DTO: the current entry projection plus its windows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DemandItemDto {
    pub entry_id: String,
    pub kind: String,
    pub status: String,
    pub origin: String,
    pub is_derived: bool,
    pub title: String,
    pub content: String,
    pub intent: Option<String>,
    pub subject: Vec<JsonMap>,
    pub subject_hash: String,
    pub security_level: String,
    pub cloud_policy: String,
    pub pinned: bool,
    pub user_confirmed: bool,
    pub confirmed_assertion: bool,
    pub revision: u32,
    pub content_hash: String,
    pub evidence_state: String,
    #[serde(serialize_with = "serialize_utc_micros_opt")]
    pub last_activity_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "serialize_utc_micros")]
    pub updated_at: DateTime<Utc>,
    pub activity_state: String,
    pub emerging: bool,
    pub windows: Vec<DemandWindowDto>,
}

/// Result of [`DemandProjector::list_demands`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DemandListDto {
    pub demands: Vec<DemandItemDto>,
    pub count: usize,
    pub limit: u32,
    pub windows: Vec<u32>,
    pub status: Option<String>,
    #[serde(serialize_with = "serialize_utc_micros")]
    pub as_of: DateTime<Utc>,
    pub time_zone: String,
    pub algorithm_version: String,
    pub settings_hash: String,
    pub backfill_status: String,
    #[serde(serialize_with = "serialize_utc_micros_opt")]
    pub observation_started_at: Option<DateTime<Utc>>,
}

/// Filters for [`DemandProjector::list_demands`]. Empty `windows` means 7/30/90.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemandListQuery {
    pub windows: Vec<u32>,
    pub limit: u32,
    pub status: Option<String>,
}

impl Default for DemandListQuery {
    fn default() -> Self {
        Self {
            windows: Vec::new(),
            limit: DEFAULT_DEMAND_LIMIT,
            status: None,
        }
    }
}

/// One entry that could not be refreshed/created during a bounded rebuild.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DemandFailure {
    pub entry_id: Option<String>,
    pub code: String,
}

/// Result of [`DemandProjector::refresh_all`] / [`DemandProjector::rebuild`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DemandRebuildReport {
    pub refreshed: usize,
    pub created: usize,
    pub failed: usize,
    pub failures: Vec<DemandFailure>,
    pub entry_ids: Vec<String>,
    #[serde(serialize_with = "serialize_utc_micros")]
    pub as_of: DateTime<Utc>,
    pub time_zone: String,
    pub algorithm_version: String,
    pub settings_hash: String,
    pub backfill_status: String,
    pub checkpoint: i64,
    pub event_watermark: i64,
}

/// One outbox row that could not be applied by the demands projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DemandApplyFailure {
    pub sequence: i64,
    pub code: String,
}

/// Result of [`DemandProjector::apply_pending_events`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DemandApplyReport {
    pub scanned: usize,
    pub applied: usize,
    pub refreshed: usize,
    pub failed: usize,
    pub failures: Vec<DemandApplyFailure>,
    pub entry_ids: Vec<String>,
    #[serde(serialize_with = "serialize_utc_micros")]
    pub as_of: DateTime<Utc>,
    pub time_zone: String,
    pub algorithm_version: String,
    pub settings_hash: String,
    pub backfill_status: String,
    pub checkpoint: i64,
    pub event_watermark: i64,
}

/// One current `memory_entries` projection.
#[derive(Debug, Clone, PartialEq)]
pub struct DemandEntry {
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

impl DemandEntry {
    /// A confirmation is valid only for the exact revision/content hash/evidence
    /// epoch it was given for. Any semantic edit, evidence epoch change or
    /// policy tightening invalidates it instead of silently carrying over.
    #[must_use]
    pub fn confirmation_is_valid(&self) -> bool {
        self.user_confirmed_at.is_some()
            && self.confirmed_revision == Some(self.current_revision)
            && self.confirmed_content_hash.as_deref() == Some(self.content_hash.as_str())
            && self.confirmed_evidence_epoch == Some(self.evidence_epoch)
    }

    fn demand_intent(&self) -> Result<&MemoryIntent> {
        self.intent.as_ref().ok_or_else(|| {
            IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "a demand entry must have an intent",
            )
            .with_detail("field", "intent")
        })
    }

    fn demand_subject_hash(&self) -> Result<&str> {
        self.subject_hash.as_deref().ok_or_else(|| {
            IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "a demand entry must have a subject hash",
            )
            .with_detail("field", "subject_hash")
        })
    }
}

/// One made-binding produced by [`demand_suppression_signature`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemandSuppressionSignature {
    pub signature: String,
    pub key_id: String,
    pub algorithm_version: String,
}

/// Compute the forget-suppression signature for a demand identity.
///
/// The signed material matches the Python projection: the canonical identity
/// `(kind=demand, intent, subject)` plus a case-folded semantic key. The local
/// HMAC key is created on first use; forgetting is the only writer of an actual
/// suppression row and T4 owns that flow.
pub fn demand_suppression_signature(
    data_dir: &Path,
    intent: &str,
    subject_json: &str,
) -> Result<DemandSuppressionSignature> {
    let intent = MemoryIntent::parse(intent)?.as_str().to_owned();
    let encoded = canonical_subject_json(subject_json)?;
    let key = load_or_create_suppression_key(data_dir)?;
    let signature = compute_demand_signature(key.bytes(), &intent, &encoded)?;
    Ok(DemandSuppressionSignature {
        signature,
        key_id: key.key_id().to_owned(),
        algorithm_version: SUPPRESSION_ALGORITHM_VERSION.to_owned(),
    })
}

/// Rebuildable high-frequency demand projector.
///
/// Every method takes the caller's connection/transaction: an entry revision,
/// its rolling rows, the audit row and the outbox row are committed or rolled
/// back together. The projector never opens its own transaction.
#[derive(Debug, Clone)]
pub struct DemandProjector {
    data_dir: PathBuf,
}

impl DemandProjector {
    /// Build a projector rooted at the application data directory (used only to
    /// resolve the local suppression-signing key).
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    /// The application data directory this projector was built with.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Return whether one window clears the configured high-frequency bar.
    ///
    /// The decayed score, pin state and confirmation never participate: they
    /// must not be able to replace the deterministic thresholds.
    #[must_use]
    pub fn thresholds_met(window: &DemandWindowDto, settings: &MemorySettings) -> bool {
        let thresholds = &settings.high_frequency;
        window.qualified_count >= i64::from(thresholds.min_count)
            && window.active_days >= i64::from(thresholds.min_active_days)
            && window.distinct_sessions >= i64::from(thresholds.min_distinct_sessions)
    }

    /// Return the demand entry bound to one identity, creating a derived
    /// candidate when none exists.
    ///
    /// `None` means the identity is covered by a forget suppression: the caller
    /// must not recreate it. The subject is copied from the validated identity,
    /// never re-inferred from free text.
    pub fn ensure_entry(
        &self,
        tx: &Transaction<'_>,
        identity: &DemandIdentity,
        now: DateTime<Utc>,
    ) -> Result<Option<DemandEntry>> {
        Ok(self
            .ensure_entry_inner(tx, identity, now)?
            .map(|(entry, _created)| entry))
    }

    /// Return the current entry projection, or `None` when it does not exist.
    pub fn get_entry(&self, conn: &Connection, entry_id: &str) -> Result<Option<DemandEntry>> {
        let entry_id = canonical_entry_id(entry_id)?;
        find_entry(conn, &entry_id)
    }

    /// Recompute the three windows and apply the deterministic state machine.
    ///
    /// Rolling rows and a real status transition share the caller's transaction;
    /// a counter-only refresh never creates a semantic revision.
    pub fn refresh_entry(
        &self,
        tx: &Transaction<'_>,
        entry_id: &str,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
    ) -> Result<DemandItemDto> {
        let entry_id = canonical_entry_id(entry_id)?;
        let as_of = truncate_micros(as_of);
        let entry =
            find_entry(tx, &entry_id)?.ok_or_else(|| memory_not_found("memory entry not found"))?;
        if entry.kind != MemoryKind::Demand {
            return Err(only_demands_error());
        }
        let zone = resolve_time_zone(&settings.time_zone)?;
        self.refresh_entry_inner(tx, entry, settings, as_of, &zone)
    }

    /// Refresh up to `limit` existing demand entries.
    ///
    /// Preparation is read-only and runs for every entry first; an entry whose
    /// stored projection is invalid is reported by a stable code and skipped.
    /// The writes for the remaining entries then run in the caller's transaction,
    /// so a counter refresh never leaves a half-applied window set.
    pub fn refresh_all(
        &self,
        tx: &Transaction<'_>,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
        limit: u32,
    ) -> Result<DemandRebuildReport> {
        validate_batch_limit(limit)?;
        let as_of = truncate_micros(as_of);
        let zone = resolve_time_zone(&settings.time_zone)?;
        let observation = observation_started_at(tx)?;
        let watermark = event_watermark(tx)?;
        let entry_ids = select_demand_entry_ids(tx, limit)?;
        let mut prepared = Vec::with_capacity(entry_ids.len());
        let mut failures = Vec::new();
        for entry_id in &entry_ids {
            match find_entry(tx, entry_id) {
                Ok(Some(entry)) => match self.prepare_refresh(
                    tx,
                    entry,
                    settings,
                    as_of,
                    &zone,
                    observation,
                    watermark,
                ) {
                    Ok(value) => prepared.push(value),
                    Err(error) => failures.push(DemandFailure {
                        entry_id: Some(entry_id.clone()),
                        code: error_code(&error),
                    }),
                },
                Ok(None) => {}
                Err(error) => failures.push(DemandFailure {
                    entry_id: Some(entry_id.clone()),
                    code: error_code(&error),
                }),
            }
        }
        let mut refreshed = Vec::with_capacity(prepared.len());
        for value in prepared {
            let entry_id = value.entry.entry_id.clone();
            self.apply_refresh(tx, value, settings, as_of)?;
            refreshed.push(entry_id);
        }
        Ok(DemandRebuildReport {
            refreshed: refreshed.len(),
            created: 0,
            failed: failures.len(),
            failures,
            entry_ids: refreshed,
            as_of,
            time_zone: zone.name().to_owned(),
            algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
            settings_hash: settings.settings_hash(),
            backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
            checkpoint: MemoryOutbox.checkpoint(tx, PROJECTION_DEMANDS)?,
            event_watermark: watermark,
        })
    }

    /// Replay all retained qualified events into the current projection.
    ///
    /// The replay creates missing derived candidate entries (unless the identity
    /// is suppressed), recomputes every window and re-applies the threshold /
    /// confirmation / archive state machine. It never overwrites a user pin,
    /// reject, valid confirmation or manual archive: those live on the entry and
    /// are re-evaluated, not reset. The demands checkpoint only advances when
    /// the pass is complete so a failed pass can be retried.
    pub fn rebuild(
        &self,
        tx: &Transaction<'_>,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
    ) -> Result<DemandRebuildReport> {
        let as_of = truncate_micros(as_of);
        let zone = resolve_time_zone(&settings.time_zone)?;
        let observation = observation_started_at(tx)?;
        let watermark = event_watermark(tx)?;
        let identities = self.replay_identities(tx)?;
        let mut prepared = Vec::new();
        let mut failures = Vec::new();
        let mut created = 0_usize;
        let mut seen = BTreeSet::new();
        for identity in &identities {
            let (entry, was_created) = match self.ensure_entry_inner(tx, identity, as_of) {
                Ok(Some(value)) => value,
                Ok(None) => continue,
                Err(error) => {
                    let existing = self.find_demand_entry_id(tx, identity)?;
                    if let Some(entry_id) = &existing {
                        seen.insert(entry_id.clone());
                    }
                    failures.push(DemandFailure {
                        entry_id: existing,
                        code: error_code(&error),
                    });
                    continue;
                }
            };
            let entry_id = entry.entry_id.clone();
            seen.insert(entry_id.clone());
            match self.prepare_refresh(tx, entry, settings, as_of, &zone, observation, watermark) {
                Ok(value) => {
                    if was_created {
                        created += 1;
                    }
                    prepared.push(value);
                }
                Err(error) => failures.push(DemandFailure {
                    entry_id: Some(entry_id),
                    code: error_code(&error),
                }),
            }
        }
        // Existing user-created demand entries have no replayed events; they
        // still need their rolling counters refreshed.
        for entry_id in select_demand_entry_ids(tx, u32::MAX)? {
            if seen.contains(&entry_id) {
                continue;
            }
            let entry = match find_entry(tx, &entry_id) {
                Ok(Some(entry)) => entry,
                Ok(None) => continue,
                Err(error) => {
                    failures.push(DemandFailure {
                        entry_id: Some(entry_id),
                        code: error_code(&error),
                    });
                    continue;
                }
            };
            seen.insert(entry_id.clone());
            match self.prepare_refresh(tx, entry, settings, as_of, &zone, observation, watermark) {
                Ok(value) => prepared.push(value),
                Err(error) => failures.push(DemandFailure {
                    entry_id: Some(entry_id),
                    code: error_code(&error),
                }),
            }
        }
        let mut refreshed = Vec::with_capacity(prepared.len());
        for value in prepared {
            let entry_id = value.entry.entry_id.clone();
            self.apply_refresh(tx, value, settings, as_of)?;
            refreshed.push(entry_id);
        }
        let checkpoint = if failures.is_empty() {
            advance_demands_checkpoint(tx, as_of)?
        } else {
            MemoryOutbox.checkpoint(tx, PROJECTION_DEMANDS)?
        };
        if failures.is_empty() {
            record_audit(
                tx,
                "rebuild",
                "system",
                Some("memory_scope"),
                Some("global"),
                &Map::from_iter([("operation".to_owned(), Value::String("current".to_owned()))]),
                as_of,
            )?;
        }
        Ok(DemandRebuildReport {
            refreshed: refreshed.len(),
            created,
            failed: failures.len(),
            failures,
            entry_ids: refreshed,
            as_of,
            time_zone: zone.name().to_owned(),
            algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
            settings_hash: settings.settings_hash(),
            backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
            checkpoint,
            event_watermark: watermark,
        })
    }

    /// Apply one recorded event to the demand projection.
    ///
    /// `None` means the event cannot or must not promote a demand (open,
    /// folded duplicate, secret or unknown policy); the caller gets a redacted
    /// answer and nothing is written.
    pub fn apply_event(
        &self,
        tx: &Transaction<'_>,
        event_id: &str,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
    ) -> Result<Option<DemandItemDto>> {
        let as_of = truncate_micros(as_of);
        let event_id = clean_identifier(event_id, "event_id", 80)?;
        let row =
            find_event(tx, &event_id)?.ok_or_else(|| memory_not_found("memory event not found"))?;
        let identity = match self.event_identity(&row)? {
            Some(identity) => identity,
            None => return Ok(None),
        };
        self.ensure_and_refresh(tx, &identity, settings, as_of)
    }

    /// Consume pending `memory_event` outbox rows for the demands projection.
    ///
    /// Each row is applied idempotently (windows are recomputed from events) and
    /// the demands checkpoint advances in the same transaction. A missing or
    /// corrupt event is failed closed and reported instead of being counted.
    pub fn apply_pending_events(
        &self,
        tx: &Transaction<'_>,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
        limit: u32,
    ) -> Result<DemandApplyReport> {
        validate_batch_limit(limit)?;
        let as_of = truncate_micros(as_of);
        let zone = resolve_time_zone(&settings.time_zone)?;
        let pending = pending_event_rows(tx, as_of, limit)?;
        let scanned = pending.len();
        let mut applied = 0_usize;
        let mut failures = Vec::new();
        let mut done = Vec::new();
        let mut refreshed = BTreeSet::new();
        for (sequence, event_id) in pending {
            let row = match find_event(tx, &event_id) {
                Ok(Some(row)) => row,
                Ok(None) => {
                    fail_outbox(tx, sequence, ErrorCode::MemoryNotFound, as_of)?;
                    failures.push(DemandApplyFailure {
                        sequence,
                        code: ErrorCode::MemoryNotFound.as_str().to_owned(),
                    });
                    continue;
                }
                Err(error) => return Err(error),
            };
            match self.event_identity(&row) {
                Ok(Some(identity)) => {
                    match self.ensure_and_refresh(tx, &identity, settings, as_of) {
                        Ok(Some(item)) => {
                            applied += 1;
                            refreshed.insert(item.entry_id);
                            done.push(sequence);
                        }
                        Ok(None) => done.push(sequence),
                        Err(error) => return Err(error),
                    }
                }
                Ok(None) => done.push(sequence),
                Err(error) if is_validation_error(&error) => {
                    fail_outbox(tx, sequence, ErrorCode::MemoryInvalidQuery, as_of)?;
                    failures.push(DemandApplyFailure {
                        sequence,
                        code: ErrorCode::MemoryInvalidQuery.as_str().to_owned(),
                    });
                }
                Err(error) => return Err(error),
            }
        }
        if !done.is_empty() {
            MemoryOutbox.mark_done(tx, &done, &[PROJECTION_DEMANDS], as_of)?;
        }
        Ok(DemandApplyReport {
            scanned,
            applied,
            refreshed: refreshed.len(),
            failed: failures.len(),
            failures,
            entry_ids: refreshed.into_iter().collect(),
            as_of,
            time_zone: zone.name().to_owned(),
            algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
            settings_hash: settings.settings_hash(),
            backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
            checkpoint: MemoryOutbox.checkpoint(tx, PROJECTION_DEMANDS)?,
            event_watermark: event_watermark(tx)?,
        })
    }

    /// List demand entries with their persisted windows.
    ///
    /// Ordering is fixed: `pinned DESC, qualified_count DESC, decayed_score
    /// DESC, updated_at DESC, id DESC`, where the counters come from the
    /// threshold-driving window. A window that was never projected is returned
    /// as an explicit `partial` zero placeholder instead of being invented.
    pub fn list_demands(
        &self,
        conn: &Connection,
        settings: &MemorySettings,
        query: &DemandListQuery,
        as_of: DateTime<Utc>,
    ) -> Result<DemandListDto> {
        if query.limit == 0 || query.limit > MAX_DEMAND_LIMIT {
            return Err(IwError::validation(
                "limit",
                format!("limit must be 1-{MAX_DEMAND_LIMIT}"),
            ));
        }
        let requested = normalize_windows(&query.windows)?;
        let status = match &query.status {
            None => None,
            Some(value) => Some(MemoryStatus::parse(value)?),
        };
        let as_of = truncate_micros(as_of);
        let zone = resolve_time_zone(&settings.time_zone)?;
        let observation = observation_started_at(conn)?;
        let watermark = event_watermark(conn)?;
        let driving_days = settings.high_frequency.window_days;
        let mut fetch_days: Vec<u32> = requested.clone();
        for days in [driving_days, 90] {
            if !fetch_days.contains(&days) {
                fetch_days.push(days);
            }
        }
        fetch_days.sort_unstable();
        let entry_ids = select_sorted_demand_entries(conn, driving_days, status, query.limit)?;
        let stored = load_demand_rows(conn, &entry_ids, &fetch_days)?;
        let mut demands = Vec::with_capacity(entry_ids.len());
        for entry_id in &entry_ids {
            let Some(entry) = find_entry(conn, entry_id)? else {
                continue;
            };
            let by_days = windows_for_entry(
                &stored,
                entry_id,
                &fetch_days,
                settings,
                as_of,
                &zone,
                observation,
                watermark,
            )?;
            let activity_state = read_activity_state(&entry, &by_days)?;
            let emerging = emerging(&entry, &by_days, settings)?;
            let windows = requested
                .iter()
                .filter_map(|days| by_days.get(days).cloned())
                .collect();
            demands.push(build_item_dto(entry, windows, activity_state, emerging));
        }
        Ok(DemandListDto {
            count: demands.len(),
            demands,
            limit: query.limit,
            windows: requested,
            status: status.map(|value| value.as_str().to_owned()),
            as_of,
            time_zone: zone.name().to_owned(),
            algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
            settings_hash: settings.settings_hash(),
            backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
            observation_started_at: observation,
        })
    }

    /// Read one demand entry with the requested windows (defaults to 7/30/90).
    pub fn get_demand(
        &self,
        conn: &Connection,
        entry_id: &str,
        settings: &MemorySettings,
        windows: &[u32],
        as_of: DateTime<Utc>,
    ) -> Result<DemandItemDto> {
        let entry_id = canonical_entry_id(entry_id)?;
        let entry = find_entry(conn, &entry_id)?
            .ok_or_else(|| memory_not_found("memory entry not found"))?;
        if entry.kind != MemoryKind::Demand {
            return Err(only_demands_error());
        }
        let requested = normalize_windows(windows)?;
        let as_of = truncate_micros(as_of);
        let zone = resolve_time_zone(&settings.time_zone)?;
        let observation = observation_started_at(conn)?;
        let watermark = event_watermark(conn)?;
        let driving_days = settings.high_frequency.window_days;
        let mut fetch_days = requested.clone();
        for days in [driving_days, 90] {
            if !fetch_days.contains(&days) {
                fetch_days.push(days);
            }
        }
        fetch_days.sort_unstable();
        let stored = load_demand_rows(conn, std::slice::from_ref(&entry.entry_id), &fetch_days)?;
        let by_days = windows_for_entry(
            &stored,
            &entry.entry_id,
            &fetch_days,
            settings,
            as_of,
            &zone,
            observation,
            watermark,
        )?;
        let activity_state = read_activity_state(&entry, &by_days)?;
        let emerging = emerging(&entry, &by_days, settings)?;
        let windows = requested
            .iter()
            .filter_map(|days| by_days.get(days).cloned())
            .collect();
        Ok(build_item_dto(entry, windows, activity_state, emerging))
    }

    /// Apply one trusted confirm/reject/pin/unpin with a complete revision.
    ///
    /// `expected_revision` is mandatory optimistic concurrency: a stale caller
    /// gets `memory_revision_conflict` instead of overwriting another change.
    /// Confirm and pin fail closed while the identity is suppressed; a rejected
    /// entry must be restored by the user before it can be confirmed.
    pub fn apply_feedback(
        &self,
        tx: &Transaction<'_>,
        entry_id: &str,
        action: MemoryFeedbackAction,
        expected_revision: u32,
        actor: &str,
        now: DateTime<Utc>,
    ) -> Result<DemandEntry> {
        let entry_id = canonical_entry_id(entry_id)?;
        let now = truncate_micros(now);
        let entry =
            find_entry(tx, &entry_id)?.ok_or_else(|| memory_not_found("memory entry not found"))?;
        if entry.kind != MemoryKind::Demand {
            return Err(only_demands_error());
        }
        if expected_revision != entry.current_revision {
            return Err(IwError::new(
                ErrorCode::MemoryRevisionConflict,
                "memory entry revision conflict",
            )
            .with_detail("entry_id", entry.entry_id.clone())
            .with_detail("expected_revision", expected_revision)
            .with_detail("current_revision", entry.current_revision));
        }
        let actor = validate_actor(actor)?;
        let next_revision = entry
            .current_revision
            .checked_add(1)
            .ok_or_else(|| IwError::internal("memory entry revision is out of range"))?;
        let preserving_confirmation = entry.confirmation_is_valid();
        let (revision, reason, audit) = match action {
            MemoryFeedbackAction::Confirm => {
                if entry.status == MemoryStatus::Rejected {
                    return Err(IwError::new(
                        ErrorCode::MemoryInvalidQuery,
                        "a rejected entry must be restored before it can be confirmed",
                    )
                    .with_detail("field", "status"));
                }
                if self.entry_suppressed(tx, &entry)? {
                    return Err(suppressed_error(&entry.entry_id));
                }
                (
                    EntryRevision {
                        status: MemoryStatus::Active,
                        pinned: entry.pinned,
                        confirmation: ConfirmationFields::bound(
                            now,
                            next_revision,
                            entry.content_hash.clone(),
                            entry.evidence_epoch,
                        ),
                    },
                    "confirm",
                    "entry_confirm",
                )
            }
            MemoryFeedbackAction::Reject => (
                EntryRevision {
                    status: MemoryStatus::Rejected,
                    pinned: entry.pinned,
                    confirmation: ConfirmationFields::cleared(),
                },
                "reject",
                "entry_reject",
            ),
            MemoryFeedbackAction::Pin => {
                if self.entry_suppressed(tx, &entry)? {
                    return Err(suppressed_error(&entry.entry_id));
                }
                (
                    EntryRevision {
                        status: entry.status,
                        pinned: true,
                        confirmation: if preserving_confirmation {
                            ConfirmationFields::bound(
                                entry.user_confirmed_at.unwrap_or(now),
                                next_revision,
                                entry.content_hash.clone(),
                                entry.evidence_epoch,
                            )
                        } else {
                            ConfirmationFields::cleared()
                        },
                    },
                    "pin",
                    "entry_pin",
                )
            }
            MemoryFeedbackAction::Unpin => (
                EntryRevision {
                    status: entry.status,
                    pinned: false,
                    confirmation: if preserving_confirmation {
                        ConfirmationFields::bound(
                            entry.user_confirmed_at.unwrap_or(now),
                            next_revision,
                            entry.content_hash.clone(),
                            entry.evidence_epoch,
                        )
                    } else {
                        ConfirmationFields::cleared()
                    },
                },
                "unpin",
                "entry_unpin",
            ),
        };
        let updated = apply_entry_revision(tx, &entry, &revision, &actor, reason, now)?;
        record_audit(
            tx,
            audit,
            &actor,
            Some("memory_entry"),
            Some(&updated.entry_id),
            &Map::from_iter([
                ("entry_revision".to_owned(), json!(updated.current_revision)),
                (
                    "operation".to_owned(),
                    Value::String(action.as_str().to_owned()),
                ),
            ]),
            now,
        )?;
        append_entry_outbox(
            tx,
            "feedback",
            &updated,
            &Map::from_iter([
                ("entry_revision".to_owned(), json!(updated.current_revision)),
                (
                    "operation".to_owned(),
                    Value::String(action.as_str().to_owned()),
                ),
            ]),
            now,
        )?;
        Ok(updated)
    }

    // ------------------------------------------------------------------
    // Window computation
    // ------------------------------------------------------------------

    fn refresh_entry_inner(
        &self,
        tx: &Transaction<'_>,
        entry: DemandEntry,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
        zone: &MemoryTimeZone,
    ) -> Result<DemandItemDto> {
        let observation = observation_started_at(tx)?;
        let watermark = event_watermark(tx)?;
        let prepared =
            self.prepare_refresh(tx, entry, settings, as_of, zone, observation, watermark)?;
        self.apply_refresh(tx, prepared, settings, as_of)
    }

    /// Read-only half of a refresh: compute windows and the transition.
    fn prepare_refresh(
        &self,
        conn: &Connection,
        entry: DemandEntry,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
        zone: &MemoryTimeZone,
        observation: Option<DateTime<Utc>>,
        watermark: i64,
    ) -> Result<PreparedRefresh> {
        let windows =
            self.compute_windows(conn, &entry, settings, as_of, zone, observation, watermark)?;
        let suppressed = self.entry_suppressed(conn, &entry)?;
        let transition = evaluate_transition(&entry, &windows, settings, suppressed)?;
        Ok(PreparedRefresh {
            entry,
            windows,
            transition,
        })
    }

    /// Write half of a refresh; runs in the caller's transaction.
    fn apply_refresh(
        &self,
        tx: &Transaction<'_>,
        prepared: PreparedRefresh,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
    ) -> Result<DemandItemDto> {
        let PreparedRefresh {
            entry,
            windows,
            transition,
        } = prepared;
        for window in &windows {
            upsert_demand_row(tx, &entry.entry_id, window)?;
        }
        let mut current = entry;
        if transition.status != current.status {
            let next_revision = current
                .current_revision
                .checked_add(1)
                .ok_or_else(|| IwError::internal("memory entry revision is out of range"))?;
            let revision = EntryRevision {
                status: transition.status,
                pinned: current.pinned,
                confirmation: if current.confirmation_is_valid() {
                    ConfirmationFields::bound(
                        current.user_confirmed_at.unwrap_or(as_of),
                        next_revision,
                        current.content_hash.clone(),
                        current.evidence_epoch,
                    )
                } else {
                    ConfirmationFields::cleared()
                },
            };
            let reason = transition.reason.unwrap_or("evaluate");
            current = apply_entry_revision(tx, &current, &revision, "rule", reason, as_of)?;
            record_audit(
                tx,
                "entry_update",
                "rule",
                Some("memory_entry"),
                Some(&current.entry_id),
                &Map::from_iter([
                    ("entry_revision".to_owned(), json!(current.current_revision)),
                    ("operation".to_owned(), Value::String(reason.to_owned())),
                ]),
                as_of,
            )?;
            append_entry_outbox(
                tx,
                "update",
                &current,
                &Map::from_iter([
                    ("entry_revision".to_owned(), json!(current.current_revision)),
                    ("operation".to_owned(), Value::String(reason.to_owned())),
                ]),
                as_of,
            )?;
        }
        touch_statistics(tx, &current.entry_id, &windows, as_of)?;
        let fresh = find_entry(tx, &current.entry_id)?
            .ok_or_else(|| memory_not_found("memory entry not found"))?;
        let emerging = emerging_from_windows(&fresh, &windows, settings)?;
        Ok(build_item_dto(
            fresh,
            windows,
            transition.activity_state,
            emerging,
        ))
    }

    fn compute_windows(
        &self,
        conn: &Connection,
        entry: &DemandEntry,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
        zone: &MemoryTimeZone,
        observation: Option<DateTime<Utc>>,
        watermark: i64,
    ) -> Result<Vec<DemandWindowDto>> {
        let intent = entry.demand_intent()?.as_str().to_owned();
        let subject_hash = entry.demand_subject_hash()?.to_owned();
        let horizon =
            as_of.checked_sub_signed(TimeDelta::days(i64::from(settings.event_retention_days)));
        let mut windows = Vec::with_capacity(DEMAND_WINDOWS.len());
        for days in DEMAND_WINDOWS {
            let (start, end) = window_bounds(as_of, days, zone)?;
            let (previous_start, previous_end) = previous_window_bounds(as_of, days, zone)?;
            let current = self.scan_window(
                conn,
                &WindowParams {
                    intent: &intent,
                    subject_hash: &subject_hash,
                    start,
                    end,
                    as_of,
                    half_life_days: settings.half_life_days,
                    zone,
                },
            )?;
            let previous = self.scan_window(
                conn,
                &WindowParams {
                    intent: &intent,
                    subject_hash: &subject_hash,
                    start: previous_start,
                    end: previous_end,
                    as_of,
                    half_life_days: settings.half_life_days,
                    zone,
                },
            )?;
            let coverage = window_coverage(start, observation, horizon);
            windows.push(DemandWindowDto {
                window_days: days,
                raw_event_count: current.raw_event_count,
                qualified_count: current.qualified_count,
                active_days: i64::try_from(current.active_days.len()).unwrap_or(i64::MAX),
                distinct_sessions: i64::try_from(current.sessions.len()).unwrap_or(i64::MAX),
                retained_window_first: current.first,
                retained_window_last: current.last,
                previous_qualified_count: previous.qualified_count,
                delta: current.qualified_count - previous.qualified_count,
                decayed_score: current.decayed_score,
                half_life_days: settings.half_life_days,
                window_start: start,
                window_end: end,
                time_zone: zone.name().to_owned(),
                as_of,
                observation_started_at: observation,
                backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
                window_coverage: coverage.as_str().to_owned(),
                algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
                event_watermark: watermark,
                settings_hash: settings.settings_hash(),
                computed: true,
            });
        }
        Ok(windows)
    }

    fn scan_window(&self, conn: &Connection, params: &WindowParams<'_>) -> Result<WindowScan> {
        let sql = "SELECT occurred_at, session_id, event_type, is_counted, \
                   promotion_eligible, subject_type, subject_id, subject_json, \
                   subject_hash, security_level, cloud_policy, intent FROM memory_events \
                   WHERE intent = ?1 AND subject_hash = ?2 AND event_type <> 'open' \
                   AND occurred_at >= ?3 AND occurred_at < ?4 \
                   AND security_level IN ('normal', 'private') \
                   AND cloud_policy IN ('local_only', 'cloud_allowed') \
                   ORDER BY occurred_at, id";
        let mut statement = conn
            .prepare(sql)
            .map_err(|error| storage_error("failed to prepare the demand window query", &error))?;
        let rows = statement
            .query_map(
                params![
                    params.intent,
                    params.subject_hash,
                    ts_to_micros(params.start),
                    ts_to_micros(params.end)
                ],
                raw_event_scan_row,
            )
            .map_err(|error| storage_error("failed to read demand window events", &error))?;
        let mut scan = WindowScan::default();
        let half_life = f64::from(params.half_life_days);
        for row in rows {
            let raw = row
                .map_err(|error| storage_error("failed to decode a demand window event", &error))?;
            let Some(event) = verify_scanned_event(&raw, params.intent, params.subject_hash)?
            else {
                continue;
            };
            scan.raw_event_count += 1;
            if !event.is_counted || !event.promotion_eligible {
                continue;
            }
            scan.qualified_count += 1;
            scan.active_days
                .insert(local_day(event.occurred_at, params.zone));
            if let Some(session) = event.session_id.as_deref() {
                if !session.trim().is_empty() {
                    scan.sessions.insert(session.to_owned());
                }
            }
            if scan.first.is_none() {
                scan.first = Some(event.occurred_at);
            }
            scan.last = Some(event.occurred_at);
            let balance = params.as_of.signed_duration_since(event.occurred_at);
            let micros = balance.num_microseconds().unwrap_or(0);
            let age_days = (micros as f64 / MICROS_PER_DAY).max(0.0);
            if half_life > 0.0 {
                scan.decayed_score += 0.5_f64.powf(age_days / half_life);
            }
        }
        Ok(scan)
    }

    // ------------------------------------------------------------------
    // Rebuild / apply helpers
    // ------------------------------------------------------------------

    fn replay_identities(&self, conn: &Connection) -> Result<Vec<DemandIdentity>> {
        let mut statement = conn
            .prepare(
                "SELECT occurred_at, session_id, event_type, is_counted, \
                 promotion_eligible, subject_type, subject_id, subject_json, subject_hash, \
                 security_level, cloud_policy, intent FROM memory_events \
                 WHERE event_type <> 'open' AND is_counted = 1 AND promotion_eligible = 1 \
                 AND security_level IN ('normal', 'private') \
                 AND cloud_policy IN ('local_only', 'cloud_allowed') \
                 ORDER BY occurred_at DESC, id DESC",
            )
            .map_err(|error| storage_error("failed to prepare the demand replay query", &error))?;
        let rows = statement
            .query_map([], raw_event_scan_row)
            .map_err(|error| storage_error("failed to read replay events", &error))?;
        let mut seen = BTreeSet::new();
        let mut identities = Vec::new();
        for row in rows {
            let raw = row
                .map_err(|error| storage_error("failed to decode a demand replay event", &error))?;
            if verify_replay_event(&raw)?.is_none() {
                continue;
            }
            match DemandIdentity::new(
                &raw.intent,
                &raw.subject_type,
                raw.subject_id.as_deref(),
                &raw.subject_json,
                &raw.subject_hash,
            ) {
                Ok(identity) => {
                    if seen.insert((identity.intent.clone(), identity.subject_hash.clone())) {
                        identities.push(identity);
                    }
                }
                // A corrupt event row never enters the projection (fail closed).
                Err(error) if is_validation_error(&error) => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(identities)
    }

    fn ensure_and_refresh(
        &self,
        tx: &Transaction<'_>,
        identity: &DemandIdentity,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
    ) -> Result<Option<DemandItemDto>> {
        let Some(entry) = self.ensure_entry(tx, identity, as_of)? else {
            return Ok(None);
        };
        self.refresh_entry(tx, &entry.entry_id, settings, as_of)
            .map(Some)
    }

    fn ensure_entry_inner(
        &self,
        tx: &Transaction<'_>,
        identity: &DemandIdentity,
        now: DateTime<Utc>,
    ) -> Result<Option<(DemandEntry, bool)>> {
        let now = truncate_micros(now);
        if let Some(existing) = self.find_demand_entry(tx, identity)? {
            return Ok(Some((existing, false)));
        }
        if self.identity_suppressed(tx, &identity.intent, &identity.subject_json)? {
            return Ok(None);
        }
        let filters: Vec<JsonMap> = decode_subject(&identity.subject_json);
        let label = if filters.is_empty() {
            identity.subject_type.clone()
        } else {
            filters
                .iter()
                .filter_map(|filter| {
                    let kind = filter.get("type").and_then(Value::as_str)?;
                    let value = filter.get("value").and_then(Value::as_str)?;
                    Some(format!("{kind}={value}"))
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let title = truncate_chars(
            &format!("Frequent {}: {label}", identity.intent),
            MAX_MEMORY_TITLE_CHARS,
        );
        let content = format!(
            "Repeated explicit {} actions on {label}. Derived only from counted behaviour \
             events; no query text is stored.",
            identity.intent
        );
        let intent = MemoryIntent::parse(&identity.intent)?;
        let content_hash = entry_content_hash(
            MemoryKind::Demand,
            &title,
            &content,
            Some(intent),
            &identity.subject_json,
        )?;
        let security = self
            .evidence_security(tx, &identity.intent, &identity.subject_hash)?
            .to_owned();
        let security_level = SecurityLevel::parse(&security, "security_level")?;
        let entry = DemandEntry {
            entry_id: Uuid::now_v7().to_string(),
            kind: MemoryKind::Demand,
            status: MemoryStatus::Candidate,
            origin: ActorKind::Rule,
            is_derived: true,
            title,
            content,
            intent: Some(intent),
            subject_json: identity.subject_json.clone(),
            subject_hash: Some(identity.subject_hash.clone()),
            security_level,
            cloud_policy: CloudPolicy::LocalOnly,
            pinned: false,
            user_confirmed_at: None,
            confirmed_revision: None,
            confirmed_content_hash: None,
            confirmed_evidence_epoch: None,
            current_revision: 1,
            content_hash,
            algorithm_version: Some(DEMAND_ALGORITHM_VERSION.to_owned()),
            evidence_state: MemoryEvidenceState::Supported,
            evidence_epoch: 0,
            last_evidence_at: None,
            last_activity_at: None,
            created_at: now,
            updated_at: now,
        };
        insert_entry(tx, &entry)?;
        insert_revision(tx, &entry, "rule", "create", now)?;
        record_audit(
            tx,
            "entry_create",
            "rule",
            Some("memory_entry"),
            Some(&entry.entry_id),
            &Map::from_iter([("entry_revision".to_owned(), json!(1))]),
            now,
        )?;
        append_entry_outbox(
            tx,
            "create",
            &entry,
            &Map::from_iter([("entry_revision".to_owned(), json!(1))]),
            now,
        )?;
        Ok(Some((entry, true)))
    }

    fn find_demand_entry(
        &self,
        conn: &Connection,
        identity: &DemandIdentity,
    ) -> Result<Option<DemandEntry>> {
        match self.find_demand_entry_id(conn, identity)? {
            None => Ok(None),
            Some(entry_id) => find_entry(conn, &entry_id),
        }
    }

    fn find_demand_entry_id(
        &self,
        conn: &Connection,
        identity: &DemandIdentity,
    ) -> Result<Option<String>> {
        conn.query_row(
            "SELECT id FROM memory_entries WHERE kind = 'demand' AND intent = ?1 \
             AND subject_hash = ?2 \
             ORDER BY (status = 'rejected') ASC, updated_at DESC, id DESC LIMIT 1",
            params![identity.intent, identity.subject_hash],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage_error("failed to look up a demand entry", &error))
    }

    fn evidence_security(
        &self,
        conn: &Connection,
        intent: &str,
        subject_hash: &str,
    ) -> Result<&'static str> {
        let private: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM memory_events WHERE intent = ?1 AND subject_hash = ?2 \
                 AND security_level = 'private' LIMIT 1",
                params![intent, subject_hash],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| storage_error("failed to read demand evidence policy", &error))?;
        Ok(if private.is_some() {
            "private"
        } else {
            "normal"
        })
    }

    fn event_identity(&self, row: &RawEvent) -> Result<Option<DemandIdentity>> {
        let event_type = MemoryEventType::parse(&row.event_type)?;
        if event_type == MemoryEventType::Open {
            return Ok(None);
        }
        let security = SecurityLevel::parse(&row.security_level, "security_level")?;
        if security == SecurityLevel::Secret {
            return Ok(None);
        }
        // Unknown cloud policy values are a validation error: the caller fails
        // the row closed instead of counting it.
        let _ = CloudPolicy::parse(&row.cloud_policy, "cloud_policy")?;
        if !row.is_counted || !row.promotion_eligible {
            return Ok(None);
        }
        DemandIdentity::new(
            &row.intent,
            &row.subject_type,
            row.subject_id.as_deref(),
            &row.subject_json,
            &row.subject_hash,
        )
        .map(Some)
    }

    // ------------------------------------------------------------------
    // Suppression
    // ------------------------------------------------------------------

    fn entry_suppressed(&self, conn: &Connection, entry: &DemandEntry) -> Result<bool> {
        let intent = entry.demand_intent()?.as_str();
        self.identity_suppressed(conn, intent, &entry.subject_json)
    }

    fn identity_suppressed(
        &self,
        conn: &Connection,
        intent: &str,
        subject_json: &str,
    ) -> Result<bool> {
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM memory_suppressions", [], |row| {
                row.get(0)
            })
            .map_err(|error| storage_error("failed to read memory suppressions", &error))?;
        if total == 0 {
            return Ok(false);
        }
        // A suppression cannot be verified without its signing key: fail closed
        // rather than creating a replacement key that would resurrect forgotten
        // semantics.
        let key = read_suppression_key(&self.data_dir)?;
        let encoded = canonical_subject_json(subject_json)?;
        let intent = MemoryIntent::parse(intent)?.as_str().to_owned();
        let signature = compute_demand_signature(key.bytes(), &intent, &encoded)?;
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM memory_suppressions WHERE signature = ?1",
                [signature],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| storage_error("failed to look up a memory suppression", &error))?;
        Ok(found.is_some())
    }
}

// ---------------------------------------------------------------------------
// State machine
// ---------------------------------------------------------------------------

struct Transition {
    status: MemoryStatus,
    reason: Option<&'static str>,
    activity_state: &'static str,
}

/// Read-only result of one refresh, applied in the caller's transaction.
struct PreparedRefresh {
    entry: DemandEntry,
    windows: Vec<DemandWindowDto>,
    transition: Transition,
}

fn evaluate_transition(
    entry: &DemandEntry,
    windows: &[DemandWindowDto],
    settings: &MemorySettings,
    suppressed: bool,
) -> Result<Transition> {
    let ninety = find_window(windows, 90)?;
    let driving = find_window(windows, settings.high_frequency.window_days)?;
    let current = entry.status;
    if suppressed {
        return Ok(Transition {
            status: current,
            reason: None,
            activity_state: ACTIVITY_SUPPRESSED,
        });
    }
    if current == MemoryStatus::Rejected {
        return Ok(Transition {
            status: current,
            reason: None,
            activity_state: ACTIVITY_REJECTED,
        });
    }
    if current == MemoryStatus::Archived {
        if !entry.confirmation_is_valid()
            && ninety
                .retained_window_last
                .is_some_and(|latest| latest >= entry.updated_at)
        {
            // Only evidence that arrived after the archive revives the
            // projection, and it stays a candidate: a shadow rebuild must not
            // override a user's manual archive, and one event must not jump
            // straight back to a threshold-backed active.
            return Ok(Transition {
                status: MemoryStatus::Candidate,
                reason: Some(REASON_REVIVE),
                activity_state: ACTIVITY_CANDIDATE,
            });
        }
        return Ok(Transition {
            status: MemoryStatus::Archived,
            reason: None,
            activity_state: ACTIVITY_ARCHIVED,
        });
    }
    if entry.confirmation_is_valid() {
        let idle = ninety.qualified_count == 0;
        return Ok(Transition {
            status: MemoryStatus::Active,
            reason: if current == MemoryStatus::Active {
                None
            } else {
                Some(REASON_PROMOTION)
            },
            activity_state: if idle {
                ACTIVITY_STALE
            } else {
                ACTIVITY_CONFIRMED_ASSERTION
            },
        });
    }
    if ninety.qualified_count == 0 {
        if entry.pinned {
            return Ok(Transition {
                status: current,
                reason: None,
                activity_state: ACTIVITY_STALE,
            });
        }
        return Ok(Transition {
            status: MemoryStatus::Archived,
            reason: Some(REASON_ARCHIVE),
            activity_state: ACTIVITY_ARCHIVED,
        });
    }
    if DemandProjector::thresholds_met(driving, settings) {
        return Ok(Transition {
            status: MemoryStatus::Active,
            reason: if current == MemoryStatus::Active {
                None
            } else {
                Some(REASON_PROMOTION)
            },
            activity_state: ACTIVITY_ACTIVE,
        });
    }
    if current == MemoryStatus::Active {
        return Ok(Transition {
            status: MemoryStatus::Candidate,
            reason: Some(REASON_DEMOTE),
            activity_state: ACTIVITY_CANDIDATE,
        });
    }
    Ok(Transition {
        status: current,
        reason: None,
        activity_state: ACTIVITY_CANDIDATE,
    })
}

fn read_activity_state(
    entry: &DemandEntry,
    by_days: &BTreeMap<u32, DemandWindowDto>,
) -> Result<&'static str> {
    let idle = by_days
        .get(&90)
        .is_some_and(|window| window.computed && window.qualified_count == 0);
    Ok(match entry.status {
        MemoryStatus::Rejected => ACTIVITY_REJECTED,
        MemoryStatus::Archived => ACTIVITY_ARCHIVED,
        MemoryStatus::Active if entry.confirmation_is_valid() => {
            if idle {
                ACTIVITY_STALE
            } else {
                ACTIVITY_CONFIRMED_ASSERTION
            }
        }
        MemoryStatus::Active => ACTIVITY_ACTIVE,
        MemoryStatus::Candidate if entry.confirmation_is_valid() => {
            if idle {
                ACTIVITY_STALE
            } else {
                ACTIVITY_CONFIRMED_ASSERTION
            }
        }
        MemoryStatus::Candidate if idle => ACTIVITY_STALE,
        MemoryStatus::Candidate => ACTIVITY_CANDIDATE,
    })
}

fn emerging(
    entry: &DemandEntry,
    by_days: &BTreeMap<u32, DemandWindowDto>,
    settings: &MemorySettings,
) -> Result<bool> {
    if entry.status != MemoryStatus::Candidate {
        return Ok(false);
    }
    let driving = by_days
        .get(&settings.high_frequency.window_days)
        .ok_or_else(|| IwError::internal("the driving demand window is missing"))?;
    Ok(!DemandProjector::thresholds_met(driving, settings))
}

fn emerging_from_windows(
    entry: &DemandEntry,
    windows: &[DemandWindowDto],
    settings: &MemorySettings,
) -> Result<bool> {
    if entry.status != MemoryStatus::Candidate {
        return Ok(false);
    }
    let driving = find_window(windows, settings.high_frequency.window_days)?;
    Ok(!DemandProjector::thresholds_met(driving, settings))
}

fn find_window(windows: &[DemandWindowDto], days: u32) -> Result<&DemandWindowDto> {
    windows
        .iter()
        .find(|window| window.window_days == days)
        .ok_or_else(|| IwError::internal("a required demand window is missing"))
}

// ---------------------------------------------------------------------------
// Entry storage
// ---------------------------------------------------------------------------

struct ConfirmationFields {
    user_confirmed_at: Option<DateTime<Utc>>,
    revision: Option<u32>,
    content_hash: Option<String>,
    evidence_epoch: Option<i64>,
}

impl ConfirmationFields {
    fn bound(
        confirmed_at: DateTime<Utc>,
        revision: u32,
        content_hash: String,
        evidence_epoch: i64,
    ) -> Self {
        Self {
            user_confirmed_at: Some(confirmed_at),
            revision: Some(revision),
            content_hash: Some(content_hash),
            evidence_epoch: Some(evidence_epoch),
        }
    }

    fn cleared() -> Self {
        Self {
            user_confirmed_at: None,
            revision: None,
            content_hash: None,
            evidence_epoch: None,
        }
    }
}

struct EntryRevision {
    status: MemoryStatus,
    pinned: bool,
    confirmation: ConfirmationFields,
}

fn apply_entry_revision(
    tx: &Transaction<'_>,
    current: &DemandEntry,
    revision: &EntryRevision,
    actor: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<DemandEntry> {
    let next_revision = current
        .current_revision
        .checked_add(1)
        .ok_or_else(|| IwError::internal("memory entry revision is out of range"))?;
    let changed = tx
        .execute(
            "UPDATE memory_entries SET current_revision = ?1, status = ?2, pinned = ?3, \
             user_confirmed_at = ?4, confirmed_revision = ?5, confirmed_content_hash = ?6, \
             confirmed_evidence_epoch = ?7, updated_at = ?8 \
             WHERE id = ?9 AND current_revision = ?10",
            params![
                i64::from(next_revision),
                revision.status.as_str(),
                i64::from(u8::from(revision.pinned)),
                revision.confirmation.user_confirmed_at.map(ts_to_micros),
                revision.confirmation.revision.map(i64::from),
                revision.confirmation.content_hash.as_deref(),
                revision.confirmation.evidence_epoch,
                ts_to_micros(now),
                current.entry_id,
                i64::from(current.current_revision),
            ],
        )
        .map_err(|error| storage_error("failed to update a demand entry revision", &error))?;
    if changed == 0 {
        return Err(IwError::new(
            ErrorCode::MemoryRevisionConflict,
            "memory entry revision conflict",
        )
        .with_detail("entry_id", current.entry_id.clone())
        .with_detail("current_revision", current.current_revision));
    }
    let updated = DemandEntry {
        entry_id: current.entry_id.clone(),
        kind: current.kind,
        status: revision.status,
        origin: current.origin,
        is_derived: current.is_derived,
        title: current.title.clone(),
        content: current.content.clone(),
        intent: current.intent,
        subject_json: current.subject_json.clone(),
        subject_hash: current.subject_hash.clone(),
        security_level: current.security_level,
        cloud_policy: current.cloud_policy,
        pinned: revision.pinned,
        user_confirmed_at: revision.confirmation.user_confirmed_at,
        confirmed_revision: revision.confirmation.revision,
        confirmed_content_hash: revision.confirmation.content_hash.clone(),
        confirmed_evidence_epoch: revision.confirmation.evidence_epoch,
        current_revision: next_revision,
        content_hash: current.content_hash.clone(),
        algorithm_version: current.algorithm_version.clone(),
        evidence_state: current.evidence_state,
        evidence_epoch: current.evidence_epoch,
        last_evidence_at: current.last_evidence_at,
        last_activity_at: current.last_activity_at,
        created_at: current.created_at,
        updated_at: now,
    };
    insert_revision(tx, &updated, actor, reason, now)?;
    Ok(updated)
}

fn insert_entry(tx: &Transaction<'_>, entry: &DemandEntry) -> Result<()> {
    tx.execute(
        "INSERT INTO memory_entries(id, kind, status, origin, is_derived, title, content, \
         intent, subject_json, subject_hash, security_level, cloud_policy, pinned, \
         user_confirmed_at, confirmed_revision, confirmed_content_hash, \
         confirmed_evidence_epoch, current_revision, content_hash, algorithm_version, \
         evidence_state, evidence_epoch, last_evidence_at, last_activity_at, created_at, \
         updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, \
         ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)",
        params![
            entry.entry_id,
            entry.kind.as_str(),
            entry.status.as_str(),
            entry.origin.as_str(),
            i64::from(u8::from(entry.is_derived)),
            entry.title,
            entry.content,
            entry.intent.map(|intent| intent.as_str()),
            entry.subject_json,
            entry.subject_hash.as_deref(),
            entry.security_level.as_str(),
            entry.cloud_policy.as_str(),
            i64::from(u8::from(entry.pinned)),
            entry.user_confirmed_at.map(ts_to_micros),
            entry.confirmed_revision.map(i64::from),
            entry.confirmed_content_hash.as_deref(),
            entry.confirmed_evidence_epoch,
            i64::from(entry.current_revision),
            entry.content_hash,
            entry.algorithm_version.as_deref(),
            entry.evidence_state.as_str(),
            entry.evidence_epoch,
            entry.last_evidence_at.map(ts_to_micros),
            entry.last_activity_at.map(ts_to_micros),
            ts_to_micros(entry.created_at),
            ts_to_micros(entry.updated_at),
        ],
    )
    .map_err(|error| storage_error("failed to insert a demand entry", &error))?;
    Ok(())
}

fn insert_revision(
    tx: &Transaction<'_>,
    entry: &DemandEntry,
    actor: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    let reason = truncate_chars(reason.trim(), 100);
    if reason.is_empty() {
        return Err(IwError::validation(
            "change_reason",
            "change_reason must be text",
        ));
    }
    tx.execute(
        "INSERT INTO memory_entry_revisions(entry_id, revision, kind, status, origin, \
         is_derived, title, content, intent, subject_json, security_level, cloud_policy, \
         pinned, user_confirmed_at, confirmed_revision, confirmed_content_hash, \
         confirmed_evidence_epoch, evidence_state, evidence_epoch, content_hash, actor, \
         change_reason, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, \
         ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
        params![
            entry.entry_id,
            i64::from(entry.current_revision),
            entry.kind.as_str(),
            entry.status.as_str(),
            entry.origin.as_str(),
            i64::from(u8::from(entry.is_derived)),
            entry.title,
            entry.content,
            entry.intent.map(|intent| intent.as_str()),
            entry.subject_json,
            entry.security_level.as_str(),
            entry.cloud_policy.as_str(),
            i64::from(u8::from(entry.pinned)),
            entry.user_confirmed_at.map(ts_to_micros),
            entry.confirmed_revision.map(i64::from),
            entry.confirmed_content_hash.as_deref(),
            entry.confirmed_evidence_epoch,
            entry.evidence_state.as_str(),
            entry.evidence_epoch,
            entry.content_hash,
            actor,
            reason,
            ts_to_micros(now),
        ],
    )
    .map_err(|error| storage_error("failed to insert a demand entry revision", &error))?;
    Ok(())
}

fn touch_statistics(
    tx: &Transaction<'_>,
    entry_id: &str,
    windows: &[DemandWindowDto],
    _now: DateTime<Utc>,
) -> Result<()> {
    let latest = windows
        .iter()
        .filter_map(|window| window.retained_window_last)
        .max();
    let Some(latest) = latest else {
        return Ok(());
    };
    tx.execute(
        "UPDATE memory_entries SET \
         last_activity_at = CASE WHEN last_activity_at IS NULL OR last_activity_at < ?2 \
         THEN ?2 ELSE last_activity_at END, \
         last_evidence_at = CASE WHEN last_evidence_at IS NULL OR last_evidence_at < ?2 \
         THEN ?2 ELSE last_evidence_at END WHERE id = ?1",
        params![entry_id, ts_to_micros(latest)],
    )
    .map_err(|error| storage_error("failed to refresh demand activity statistics", &error))?;
    Ok(())
}

fn find_entry(conn: &Connection, entry_id: &str) -> Result<Option<DemandEntry>> {
    let sql = format!("SELECT {ENTRY_COLUMNS} FROM memory_entries WHERE id = ?1");
    let raw = conn
        .query_row(&sql, [entry_id], raw_entry_row)
        .optional()
        .map_err(|error| storage_error("failed to read a memory entry", &error))?;
    match raw {
        Some(raw) => raw.into_entry().map(Some),
        None => Ok(None),
    }
}

fn select_demand_entry_ids(conn: &Connection, limit: u32) -> Result<Vec<String>> {
    let mut statement = conn
        .prepare(
            "SELECT id FROM memory_entries WHERE kind = 'demand' \
             ORDER BY updated_at DESC, id DESC LIMIT ?1",
        )
        .map_err(|error| storage_error("failed to prepare the demand list", &error))?;
    let rows = statement
        .query_map([i64::from(limit)], |row| row.get::<_, String>(0))
        .map_err(|error| storage_error("failed to read demand entry ids", &error))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| storage_error("failed to decode demand entry ids", &error))
}

fn select_sorted_demand_entries(
    conn: &Connection,
    driving_days: u32,
    status: Option<MemoryStatus>,
    limit: u32,
) -> Result<Vec<String>> {
    let mut sql = String::from(
        "SELECT e.id FROM memory_entries e \
         LEFT JOIN memory_demands d ON d.entry_id = e.id AND d.window_days = ?1 \
         WHERE e.kind = 'demand'",
    );
    if status.is_some() {
        sql.push_str(" AND e.status = ?3");
    }
    sql.push_str(
        " ORDER BY e.pinned DESC, COALESCE(d.qualified_count, 0) DESC, \
         COALESCE(d.decayed_score, 0) DESC, e.updated_at DESC, e.id DESC LIMIT ?2",
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the demand list", &error))?;
    let rows = match status {
        None => statement
            .query_map(params![driving_days, i64::from(limit)], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| storage_error("failed to read demand entries", &error))?
            .collect::<std::result::Result<Vec<_>, _>>(),
        Some(value) => statement
            .query_map(
                params![driving_days, i64::from(limit), value.as_str()],
                |row| row.get::<_, String>(0),
            )
            .map_err(|error| storage_error("failed to read demand entries", &error))?
            .collect::<std::result::Result<Vec<_>, _>>(),
    };
    rows.map_err(|error| storage_error("failed to decode demand entry ids", &error))
}

fn load_demand_rows(
    conn: &Connection,
    entry_ids: &[String],
    window_days: &[u32],
) -> Result<BTreeMap<String, BTreeMap<u32, DemandWindowDto>>> {
    let mut stored: BTreeMap<String, BTreeMap<u32, DemandWindowDto>> = BTreeMap::new();
    if entry_ids.is_empty() || window_days.is_empty() {
        return Ok(stored);
    }
    let entry_placeholders = vec!["?"; entry_ids.len()].join(", ");
    let day_placeholders = vec!["?"; window_days.len()].join(", ");
    let sql = format!(
        "SELECT {DEMAND_COLUMNS} FROM memory_demands \
         WHERE entry_id IN ({entry_placeholders}) AND window_days IN ({day_placeholders})"
    );
    let mut values: Vec<rusqlite::types::Value> = entry_ids
        .iter()
        .map(|value| rusqlite::types::Value::Text(value.clone()))
        .collect();
    values.extend(
        window_days
            .iter()
            .map(|days| rusqlite::types::Value::Integer(i64::from(*days))),
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the demand window read", &error))?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(values), raw_demand_row)
        .map_err(|error| storage_error("failed to read demand windows", &error))?;
    for row in rows {
        let raw = row.map_err(|error| storage_error("failed to decode a demand window", &error))?;
        let (entry_id, window) = raw.into_window()?;
        stored
            .entry(entry_id)
            .or_default()
            .insert(window.window_days, window);
    }
    Ok(stored)
}

fn windows_for_entry(
    stored: &BTreeMap<String, BTreeMap<u32, DemandWindowDto>>,
    entry_id: &str,
    fetch_days: &[u32],
    settings: &MemorySettings,
    as_of: DateTime<Utc>,
    zone: &MemoryTimeZone,
    observation: Option<DateTime<Utc>>,
    watermark: i64,
) -> Result<BTreeMap<u32, DemandWindowDto>> {
    let mut by_days = BTreeMap::new();
    for days in fetch_days {
        let window = match stored.get(entry_id).and_then(|rows| rows.get(days)) {
            Some(window) => window.clone(),
            None => placeholder_window(*days, settings, as_of, zone, observation, watermark)?,
        };
        by_days.insert(*days, window);
    }
    Ok(by_days)
}

fn placeholder_window(
    days: u32,
    settings: &MemorySettings,
    as_of: DateTime<Utc>,
    zone: &MemoryTimeZone,
    observation: Option<DateTime<Utc>>,
    watermark: i64,
) -> Result<DemandWindowDto> {
    let (start, end) = window_bounds(as_of, days, zone)?;
    Ok(DemandWindowDto {
        window_days: days,
        raw_event_count: 0,
        qualified_count: 0,
        active_days: 0,
        distinct_sessions: 0,
        retained_window_first: None,
        retained_window_last: None,
        previous_qualified_count: 0,
        delta: 0,
        decayed_score: 0.0,
        half_life_days: settings.half_life_days,
        window_start: start,
        window_end: end,
        time_zone: zone.name().to_owned(),
        as_of,
        observation_started_at: observation,
        backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
        window_coverage: crate::contracts::MemoryCoverage::Partial
            .as_str()
            .to_owned(),
        algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
        event_watermark: watermark,
        settings_hash: settings.settings_hash(),
        computed: false,
    })
}

fn upsert_demand_row(tx: &Transaction<'_>, entry_id: &str, window: &DemandWindowDto) -> Result<()> {
    tx.execute(
        DEMAND_UPSERT_SQL,
        params![
            entry_id,
            i64::from(window.window_days),
            window.raw_event_count,
            window.qualified_count,
            window.active_days,
            window.distinct_sessions,
            window.retained_window_first.map(ts_to_micros),
            window.retained_window_last.map(ts_to_micros),
            window.previous_qualified_count,
            window.delta,
            window.decayed_score,
            i64::from(window.half_life_days),
            ts_to_micros(window.window_start),
            ts_to_micros(window.window_end),
            window.time_zone,
            ts_to_micros(window.as_of),
            window.observation_started_at.map(ts_to_micros),
            window.backfill_status,
            window.coverage_value(),
            window.algorithm_version,
            window.event_watermark,
            window.settings_hash,
            ts_to_micros(window.as_of),
        ],
    )
    .map_err(|error| storage_error("failed to upsert a demand window", &error))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Audit / outbox helpers
// ---------------------------------------------------------------------------

fn record_audit(
    tx: &Transaction<'_>,
    operation: &str,
    actor: &str,
    target_kind: Option<&str>,
    target_id: Option<&str>,
    details: &JsonMap,
    now: DateTime<Utc>,
) -> Result<()> {
    let operation = operation.trim();
    if !AUDIT_OPERATIONS.contains(&operation) {
        return Err(IwError::validation(
            "operation",
            "unknown memory audit operation",
        ));
    }
    let actor = validate_actor(actor)?;
    let details_json = canonical_json(&Value::Object(details.clone()))?;
    tx.execute(
        "INSERT INTO memory_audit(id, operation, actor, outcome, target_kind, target_id, \
         details_json, created_at) VALUES (?1, ?2, ?3, 'ok', ?4, ?5, ?6, ?7)",
        params![
            Uuid::now_v7().to_string(),
            operation,
            actor,
            target_kind,
            target_id,
            details_json,
            ts_to_micros(now),
        ],
    )
    .map_err(|error| storage_error("failed to record a demand audit", &error))?;
    Ok(())
}

fn append_entry_outbox(
    tx: &Transaction<'_>,
    operation: &str,
    entry: &DemandEntry,
    payload: &JsonMap,
    now: DateTime<Utc>,
) -> Result<()> {
    let mut watermark = Map::new();
    watermark.insert("entry_revision".to_owned(), json!(entry.current_revision));
    watermark.insert("entry_id".to_owned(), Value::String(entry.entry_id.clone()));
    let _ = MemoryOutbox.append(
        tx,
        OutboxAppend {
            aggregate_type: "memory_entry",
            aggregate_id: &entry.entry_id,
            operation,
            payload: Some(payload),
            watermark: Some(&watermark),
        },
        now,
    )?;
    Ok(())
}

fn advance_demands_checkpoint(tx: &Transaction<'_>, as_of: DateTime<Utc>) -> Result<i64> {
    let head: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(sequence), 0) FROM memory_outbox",
            [],
            |row| row.get(0),
        )
        .map_err(|error| storage_error("failed to read the memory outbox head", &error))?;
    MemoryOutbox.advance_checkpoint(tx, PROJECTION_DEMANDS, head, as_of)
}

fn pending_event_rows(
    conn: &Connection,
    as_of: DateTime<Utc>,
    limit: u32,
) -> Result<Vec<(i64, String)>> {
    let mut statement = conn
        .prepare(
            "SELECT sequence, aggregate_id FROM memory_outbox \
             WHERE status = 'pending' AND available_at <= ?1 \
             AND aggregate_type = 'memory_event' ORDER BY sequence LIMIT ?2",
        )
        .map_err(|error| storage_error("failed to prepare the demand outbox read", &error))?;
    let rows = statement
        .query_map(params![ts_to_micros(as_of), i64::from(limit)], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| storage_error("failed to read pending demand events", &error))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| storage_error("failed to decode pending demand events", &error))
}

fn fail_outbox(
    tx: &Transaction<'_>,
    sequence: i64,
    code: ErrorCode,
    as_of: DateTime<Utc>,
) -> Result<()> {
    MemoryOutbox.mark_failed(tx, sequence, code.as_str(), None, as_of)
}

// ---------------------------------------------------------------------------
// Event scanning
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct RawEventScan {
    occurred_at: i64,
    session_id: Option<String>,
    event_type: String,
    is_counted: i64,
    promotion_eligible: i64,
    subject_type: String,
    subject_id: Option<String>,
    subject_json: String,
    subject_hash: String,
    security_level: String,
    cloud_policy: String,
    intent: String,
}

fn raw_event_scan_row(row: &Row<'_>) -> rusqlite::Result<RawEventScan> {
    Ok(RawEventScan {
        occurred_at: row.get(0)?,
        session_id: row.get(1)?,
        event_type: row.get(2)?,
        is_counted: row.get(3)?,
        promotion_eligible: row.get(4)?,
        subject_type: row.get(5)?,
        subject_id: row.get(6)?,
        subject_json: row.get(7)?,
        subject_hash: row.get(8)?,
        security_level: row.get(9)?,
        cloud_policy: row.get(10)?,
        intent: row.get(11)?,
    })
}

#[derive(Debug)]
struct RawEvent {
    event_type: String,
    intent: String,
    subject_type: String,
    subject_id: Option<String>,
    subject_json: String,
    subject_hash: String,
    is_counted: bool,
    promotion_eligible: bool,
    security_level: String,
    cloud_policy: String,
}

fn find_event(conn: &Connection, event_id: &str) -> Result<Option<RawEvent>> {
    let row = conn
        .query_row(
            "SELECT event_type, intent, subject_type, subject_id, subject_json, \
             subject_hash, is_counted, promotion_eligible, security_level, cloud_policy \
             FROM memory_events WHERE id = ?1",
            [event_id],
            |row| {
                Ok(RawEvent {
                    event_type: row.get(0)?,
                    intent: row.get(1)?,
                    subject_type: row.get(2)?,
                    subject_id: row.get(3)?,
                    subject_json: row.get(4)?,
                    subject_hash: row.get(5)?,
                    is_counted: row.get::<_, i64>(6)? != 0,
                    promotion_eligible: row.get::<_, i64>(7)? != 0,
                    security_level: row.get(8)?,
                    cloud_policy: row.get(9)?,
                })
            },
        )
        .optional()
        .map_err(|error| storage_error("failed to read a memory event", &error))?;
    Ok(row)
}

struct ScannedEvent {
    occurred_at: DateTime<Utc>,
    session_id: Option<String>,
    is_counted: bool,
    promotion_eligible: bool,
}

#[derive(Default)]
struct WindowScan {
    raw_event_count: i64,
    qualified_count: i64,
    active_days: BTreeSet<chrono::NaiveDate>,
    sessions: BTreeSet<String>,
    first: Option<DateTime<Utc>>,
    last: Option<DateTime<Utc>>,
    decayed_score: f64,
}

struct WindowParams<'a> {
    intent: &'a str,
    subject_hash: &'a str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    as_of: DateTime<Utc>,
    half_life_days: u32,
    zone: &'a MemoryTimeZone,
}

fn verify_scanned_event(
    raw: &RawEventScan,
    intent: &str,
    subject_hash: &str,
) -> Result<Option<ScannedEvent>> {
    if raw.event_type == OPEN_EVENT {
        return Ok(None);
    }
    if raw.intent != intent || raw.subject_hash != subject_hash {
        return Ok(None);
    }
    let security = match SecurityLevel::parse(&raw.security_level, "security_level") {
        Ok(value) => value,
        Err(_) => return Ok(None),
    };
    if security == SecurityLevel::Secret {
        return Ok(None);
    }
    if CloudPolicy::parse(&raw.cloud_policy, "cloud_policy").is_err() {
        return Ok(None);
    }
    match MemoryEventType::parse(&raw.event_type) {
        Ok(MemoryEventType::Open) | Err(_) => return Ok(None),
        Ok(_) => {}
    }
    if !subject_matches_hash(&raw.subject_json, &raw.subject_hash)? {
        return Ok(None);
    }
    let occurred_at = ts_from_micros(raw.occurred_at)?;
    Ok(Some(ScannedEvent {
        occurred_at,
        session_id: raw.session_id.clone(),
        is_counted: raw.is_counted != 0,
        promotion_eligible: raw.promotion_eligible != 0,
    }))
}

fn verify_replay_event(raw: &RawEventScan) -> Result<Option<()>> {
    if raw.event_type == OPEN_EVENT {
        return Ok(None);
    }
    match MemoryEventType::parse(&raw.event_type) {
        Ok(MemoryEventType::Open) | Err(_) => return Ok(None),
        Ok(_) => {}
    }
    match SecurityLevel::parse(&raw.security_level, "security_level") {
        Ok(SecurityLevel::Normal | SecurityLevel::Private) => {}
        _ => return Ok(None),
    }
    if CloudPolicy::parse(&raw.cloud_policy, "cloud_policy").is_err() {
        return Ok(None);
    }
    if !subject_matches_hash(&raw.subject_json, &raw.subject_hash)? {
        return Ok(None);
    }
    Ok(Some(()))
}

fn subject_matches_hash(subject_json: &str, subject_hash: &str) -> Result<bool> {
    let Ok(value) = serde_json::from_str::<Value>(subject_json) else {
        return Ok(false);
    };
    let Ok(canonical) = canonical_json(&value) else {
        return Ok(false);
    };
    Ok(sha256_hex(&canonical) == subject_hash)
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
    iw_domain::ids::MemoryEntryId::parse(value, "entry_id").map(|id| id.to_string())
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

// ---------------------------------------------------------------------------
// Row decoding
// ---------------------------------------------------------------------------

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
    fn into_entry(self) -> Result<DemandEntry> {
        let current_revision =
            u32::try_from(self.current_revision).map_err(|_| corrupt("current_revision"))?;
        let confirmed_revision = self
            .confirmed_revision
            .map(|value| u32::try_from(value).map_err(|_| corrupt("confirmed_revision")))
            .transpose()?;
        Ok(DemandEntry {
            entry_id: self.id,
            kind: MemoryKind::parse(&self.kind)?,
            status: MemoryStatus::parse(&self.status)?,
            origin: ActorKind::parse(&self.origin, "origin")?,
            is_derived: self.is_derived != 0,
            title: self.title,
            content: self.content,
            intent: self
                .intent
                .as_deref()
                .map(MemoryIntent::parse)
                .transpose()?,
            subject_json: self.subject_json,
            subject_hash: self.subject_hash,
            security_level: SecurityLevel::parse(&self.security_level, "security_level")?,
            cloud_policy: CloudPolicy::parse(&self.cloud_policy, "cloud_policy")?,
            pinned: self.pinned != 0,
            user_confirmed_at: ts_from_micros_opt(self.user_confirmed_at)?,
            confirmed_revision,
            confirmed_content_hash: self.confirmed_content_hash,
            confirmed_evidence_epoch: self.confirmed_evidence_epoch,
            current_revision,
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

struct RawDemandRow {
    entry_id: String,
    window_days: i64,
    raw_event_count: i64,
    qualified_count: i64,
    active_days: i64,
    distinct_sessions: i64,
    retained_window_first: Option<i64>,
    retained_window_last: Option<i64>,
    previous_qualified_count: i64,
    delta: i64,
    decayed_score: f64,
    half_life_days: i64,
    window_start: i64,
    window_end: i64,
    time_zone: String,
    as_of: i64,
    observation_started_at: Option<i64>,
    backfill_status: String,
    window_coverage: String,
    algorithm_version: String,
    event_watermark: i64,
    settings_hash: String,
}

fn raw_demand_row(row: &Row<'_>) -> rusqlite::Result<RawDemandRow> {
    Ok(RawDemandRow {
        entry_id: row.get(0)?,
        window_days: row.get(1)?,
        raw_event_count: row.get(2)?,
        qualified_count: row.get(3)?,
        active_days: row.get(4)?,
        distinct_sessions: row.get(5)?,
        retained_window_first: row.get(6)?,
        retained_window_last: row.get(7)?,
        previous_qualified_count: row.get(8)?,
        delta: row.get(9)?,
        decayed_score: row.get(10)?,
        half_life_days: row.get(11)?,
        window_start: row.get(12)?,
        window_end: row.get(13)?,
        time_zone: row.get(14)?,
        as_of: row.get(15)?,
        observation_started_at: row.get(16)?,
        backfill_status: row.get(17)?,
        window_coverage: row.get(18)?,
        algorithm_version: row.get(19)?,
        event_watermark: row.get(20)?,
        settings_hash: row.get(21)?,
    })
}

impl RawDemandRow {
    fn into_window(self) -> Result<(String, DemandWindowDto)> {
        let window_days = u32::try_from(self.window_days).map_err(|_| corrupt("window_days"))?;
        let half_life_days =
            u32::try_from(self.half_life_days).map_err(|_| corrupt("half_life_days"))?;
        let coverage = crate::contracts::MemoryCoverage::parse(&self.window_coverage)?;
        if !matches!(
            self.backfill_status.as_str(),
            "none" | "partial" | "complete"
        ) {
            return Err(corrupt("backfill_status"));
        }
        Ok((
            self.entry_id,
            DemandWindowDto {
                window_days,
                raw_event_count: self.raw_event_count,
                qualified_count: self.qualified_count,
                active_days: self.active_days,
                distinct_sessions: self.distinct_sessions,
                retained_window_first: ts_from_micros_opt(self.retained_window_first)?,
                retained_window_last: ts_from_micros_opt(self.retained_window_last)?,
                previous_qualified_count: self.previous_qualified_count,
                delta: self.delta,
                decayed_score: self.decayed_score,
                half_life_days,
                window_start: ts_from_micros(self.window_start)?,
                window_end: ts_from_micros(self.window_end)?,
                time_zone: self.time_zone,
                as_of: ts_from_micros(self.as_of)?,
                observation_started_at: ts_from_micros_opt(self.observation_started_at)?,
                backfill_status: self.backfill_status,
                window_coverage: coverage.as_str().to_owned(),
                algorithm_version: self.algorithm_version,
                event_watermark: self.event_watermark,
                settings_hash: self.settings_hash,
                computed: true,
            },
        ))
    }
}

fn corrupt(field: &str) -> IwError {
    IwError::new(
        ErrorCode::MemoryError,
        "stored memory projection is invalid",
    )
    .with_detail("field", field)
}

// ---------------------------------------------------------------------------
// Serialization helpers
// ---------------------------------------------------------------------------

fn serialize_utc_micros<S>(
    value: &DateTime<Utc>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&format_utc_micros(*value))
}

fn serialize_utc_micros_opt<S>(
    value: &Option<DateTime<Utc>>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match value {
        Some(value) => serializer.serialize_str(&format_utc_micros(*value)),
        None => serializer.serialize_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_normalised_and_reject_unknown_values() {
        assert_eq!(normalize_windows(&[]).expect("defaults"), vec![7, 30, 90]);
        assert_eq!(normalize_windows(&[90, 7, 7]).expect("dedupe"), vec![7, 90]);
        assert!(normalize_windows(&[14]).is_err());
    }

    #[test]
    fn identities_require_a_matching_canonical_subject_hash() {
        let encoded = canonical_subject_json(r#"[{"type": "category", "value": "contract"}]"#)
            .expect("canonical subject");
        let identity = DemandIdentity::new(
            "retrieve",
            "category",
            Some("contract"),
            r#"[{"type": "category", "value": "contract"}]"#,
            sha256_hex(&encoded),
        )
        .expect("identity");
        assert_eq!(identity.subject_json, encoded);
        assert!(
            DemandIdentity::new("retrieve", "category", None, "[]", "0".repeat(64).as_str())
                .is_err()
        );
        assert!(DemandIdentity::new("bogus", "category", None, "[]", sha256_hex("[]")).is_err());
    }

    #[test]
    fn thresholds_ignore_decay_and_pin_state() {
        let settings = MemorySettings::default();
        let mut window = DemandWindowDto {
            window_days: 30,
            raw_event_count: 5,
            qualified_count: 5,
            active_days: 3,
            distinct_sessions: 3,
            retained_window_first: None,
            retained_window_last: None,
            previous_qualified_count: 0,
            delta: 5,
            decayed_score: 0.0,
            half_life_days: 30,
            window_start: format_utc_micros(Utc::now())
                .parse::<DateTime<Utc>>()
                .unwrap_or_else(|_| Utc::now()),
            window_end: Utc::now(),
            time_zone: "UTC".to_owned(),
            as_of: Utc::now(),
            observation_started_at: None,
            backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
            window_coverage: "full".to_owned(),
            algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
            event_watermark: 0,
            settings_hash: settings.settings_hash(),
            computed: true,
        };
        assert!(DemandProjector::thresholds_met(&window, &settings));
        window.decayed_score = 1_000.0;
        assert!(DemandProjector::thresholds_met(&window, &settings));
        window.distinct_sessions = 2;
        assert!(!DemandProjector::thresholds_met(&window, &settings));
    }

    #[test]
    fn hmac_matches_rfc4231_case_one() {
        let key = [0x0b_u8; 20];
        assert_eq!(
            hmac_sha256_hex(&key, b"Hi There"),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }
}
