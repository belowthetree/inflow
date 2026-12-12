//! Demand DTOs, shared public constants and UTC-micros serialization helpers.

use super::*;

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
    pub(super) fn coverage_value(&self) -> String {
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

    pub(super) fn demand_intent(&self) -> Result<&MemoryIntent> {
        self.intent.as_ref().ok_or_else(|| {
            IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "a demand entry must have an intent",
            )
            .with_detail("field", "intent")
        })
    }

    pub(super) fn demand_subject_hash(&self) -> Result<&str> {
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
