//! Metric two: processing / availability completeness (design §7).
//!
//! The metric answers one question: *can the data that is stored right now be
//! verified, parsed, classified and retrieved?* Its base unit is
//! `current item × capability`:
//!
//! `source_persisted` · `canonical_text` · `classification` · `fts` · `vector`
//!
//! Each unit is one of the six fixed states
//! `succeeded | pending | failed | unsupported | unknown | not_applicable` and
//! is mapped independently:
//!
//! * only the `items.current_revision` document, the *active* index generation's
//!   chunks and the *active* embedding generation's vectors may produce
//!   `succeeded`; a historical revision or an older generation never masks a
//!   current failure;
//! * each capability binds its own job `(job_type, item_id, revision,
//!   index_generation, embedding_generation)`, so a newer `embed_document`
//!   success cannot hide a failed `parse_document`;
//! * a job only ever supplies *status evidence*; a product that is missing
//!   makes the unit `failed` even when the job says `succeeded`;
//! * `source_persisted` only reads the latest recorded `memory_integrity_checks`
//!   row — it never probes a path or hashes an object while the dashboard is
//!   open.
//!
//! The aggregate is a micro-aggregation of units (not an average of per-item
//! percentages):
//!
//! ```text
//! applicable_count   = succeeded + pending + failed + unsupported
//! known_success_rate = applicable_count > 0 ? succeeded / applicable_count : null
//! complete           = applicable_count > 0 and succeeded == applicable_count
//!                      and unknown == 0
//! ```
//!
//! `unknown` never enters the denominator but forces `coverage.state=partial`
//! and a reason entry, so "100%" can never be shown without the unknowns that
//! qualify it. `metadata_coverage` and the two unrelated completion rates are
//! reported as explicit `null` / `no_schema` because no type schema exists yet;
//! empty tags are never penalised.
//!
//! The embedding provider availability is owned by `iw-rag` (`iw-memory` must
//! not depend on it), so the caller supplies `embedding_available` on the query.
//! When no provider is available and no embedding generation exists, `vector`
//! is `not_applicable`; an existing generation keeps it applicable so `N/A` can
//! never hide a broken vector index.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use iw_domain::enums::JobStatus;
use iw_domain::{ErrorCode, IwError, Result};
use iw_storage::vectors::EMBEDDING_ACTIVE_KEY;

use crate::composition::{CoverageDto, CoverageReasonDto};
use crate::contracts::{MemoryAudience, COMPLETENESS_ALGORITHM_VERSION};
use crate::integrity::{latest_checks, LatestCheck};
use crate::outbox::storage_error;
use crate::settings::load_memory_settings;
use crate::timezones::{format_utc_micros, MemoryTimeZone};

/// Default number of item details returned.
pub const DEFAULT_ITEM_LIMIT: u32 = 200;
/// Largest accepted number of item details.
pub const MAX_ITEM_LIMIT: u32 = 1_000;

const SUCCEEDED: &str = "succeeded";
const PENDING: &str = "pending";
const FAILED: &str = "failed";
const UNSUPPORTED: &str = "unsupported";
const UNKNOWN: &str = "unknown";
const NOT_APPLICABLE: &str = "not_applicable";

const PARSE_JOB: &str = "parse_document";
const EMBED_JOB: &str = "embed_document";

/// Parser error codes that mean "no parser can ever process this item".
const UNSUPPORTED_FORMAT_CODES: [&str; 2] = ["unsupported_format", "parser_dependency_missing"];

/// Mirrors `iw_parsing::classification::CATEGORIES`.
///
/// `iw-memory` may not depend on `iw-parsing` (layering); this stable display
/// category set is pinned here and cross-checked by the completeness tests.
const KNOWN_CATEGORIES: [&str; 7] = ["笔记", "文档", "网页", "图片", "音视频", "文件", "其他"];

/// Explicit processing expectation; never inferred per item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryExpectation {
    /// The user/type policy expects semantic processing.
    Semantic,
    /// Only the original bytes are kept.
    ArchiveOnly,
}

impl MemoryExpectation {
    /// Every accepted expectation.
    pub const ALL: [Self; 2] = [Self::Semantic, Self::ArchiveOnly];

    /// The persisted/wire string for this expectation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Semantic => "semantic",
            Self::ArchiveOnly => "archive_only",
        }
    }

    /// Parse one expectation or fail with a field-scoped `validation_error`.
    ///
    /// # Errors
    ///
    /// `validation_error` for any value outside [`Self::ALL`].
    pub fn parse(value: &str) -> Result<Self> {
        Self::parse_in(value, "expectation")
    }

    fn parse_in(value: &str, field: &str) -> Result<Self> {
        let candidate = value.trim().to_ascii_lowercase();
        if let Some(expectation) = Self::ALL
            .iter()
            .copied()
            .find(|expectation| expectation.as_str() == candidate)
        {
            return Ok(expectation);
        }
        let allowed: Vec<&str> = Self::ALL.iter().map(|item| item.as_str()).collect();
        Err(IwError::validation(
            field,
            format!("{field} must be one of: {}", allowed.join(", ")),
        )
        .with_detail("allowed", json!(allowed)))
    }
}

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

/// The six unit states counted over the whole scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct UnitCountsDto {
    pub succeeded: i64,
    pub pending: i64,
    pub failed: i64,
    pub unsupported: i64,
    pub unknown: i64,
    pub not_applicable: i64,
}

/// The five per-capability states of one item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CapabilityStatesDto {
    pub source_persisted: String,
    pub canonical_text: String,
    pub classification: String,
    pub fts: String,
    pub vector: String,
}

/// `source_persisted` evidence: record existence, availability and freshness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourcePersistedDetailDto {
    pub record_exists: bool,
    pub availability_state: String,
    pub checked_at: Option<String>,
    pub freshness: String,
    pub asset_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `canonical_text` evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CanonicalTextDetailDto {
    pub document_exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical_text_chars: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `classification` evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClassificationDetailDto {
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `fts` evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FtsDetailDto {
    pub document_exists: bool,
    pub fts_row: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub derived_from: Option<String>,
}

/// `vector` evidence: generation state plus chunk-level coverage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VectorDetailDto {
    pub provider_available: bool,
    pub embedding_generation: i64,
    pub embedding_generation_status: Option<String>,
    pub index_generation: i64,
    pub chunk_count: i64,
    pub embedded_chunk_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub derived_from: Option<String>,
}

/// All five capability details of one item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitDetailsDto {
    pub source_persisted: SourcePersistedDetailDto,
    pub canonical_text: CanonicalTextDetailDto,
    pub classification: ClassificationDetailDto,
    pub fts: FtsDetailDto,
    pub vector: VectorDetailDto,
}

/// One item's completeness row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompletenessItemDto {
    pub item_id: String,
    pub primary_type: String,
    pub expectation: String,
    pub units: CapabilityStatesDto,
    pub unit_details: UnitDetailsDto,
    pub item_complete: bool,
    pub unknown_count: i64,
}

/// Metadata coverage is intentionally `no_schema` until a type schema exists.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MetadataCoverageDto {
    pub score: Option<f64>,
    pub applicable_required_fields: i64,
    pub present_required_fields: i64,
    pub state: String,
}

impl MetadataCoverageDto {
    fn no_schema() -> Self {
        Self {
            score: None,
            applicable_required_fields: 0,
            present_required_fields: 0,
            state: "no_schema".to_owned(),
        }
    }
}

/// Result of [`CompletenessService::completeness`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompletenessDto {
    pub units: UnitCountsDto,
    pub applicable_count: i64,
    pub known_success_rate: Option<f64>,
    pub complete: bool,
    pub completion_state: String,
    pub complete_item_count: i64,
    pub eligible_item_count: i64,
    pub metadata_coverage: MetadataCoverageDto,
    pub business_plan_completion: Option<f64>,
    pub expected_completion: Option<f64>,
    pub items: Vec<CompletenessItemDto>,
    pub as_of: String,
    pub time_zone: String,
    pub algorithm_version: String,
    pub settings_hash: String,
    pub audience: String,
    pub coverage: CoverageDto,
}

/// Filters for [`CompletenessService::completeness`].
#[derive(Debug, Clone)]
pub struct CompletenessQuery {
    /// Statistics watermark echoed in the result and used for check freshness.
    pub as_of: DateTime<Utc>,
    /// Zone echoed in the result.
    pub time_zone: MemoryTimeZone,
    /// Visibility audience.
    pub audience: MemoryAudience,
    /// Wire expectation applied to items without an override.
    pub expectation: String,
    /// Optional per-item expectation overrides keyed by item id.
    pub expectations: HashMap<String, String>,
    /// Bounds the returned `items` details only; every aggregate covers all
    /// in-scope items.
    pub limit: u32,
    /// Whether item details are returned at all.
    pub include_items: bool,
    /// Whether the configured embedding provider can run right now.
    ///
    /// This is supplied by the caller because provider settings belong to
    /// `iw-rag`; an existing embedding generation keeps `vector` applicable
    /// even when this is `false`.
    pub embedding_available: bool,
}

impl CompletenessQuery {
    /// Start from the safe local, semantic, vector-disabled defaults.
    #[must_use]
    pub fn new(as_of: DateTime<Utc>, time_zone: MemoryTimeZone) -> Self {
        Self {
            as_of,
            time_zone,
            audience: MemoryAudience::Local,
            expectation: MemoryExpectation::Semantic.as_str().to_owned(),
            expectations: HashMap::new(),
            limit: DEFAULT_ITEM_LIMIT,
            include_items: true,
            embedding_available: false,
        }
    }
}

/// Completeness aggregates over one consistent read connection.
#[derive(Debug, Clone, Copy, Default)]
pub struct CompletenessService;

impl CompletenessService {
    /// A stateless service; construct once per process or per call.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Return the completeness aggregate over every in-scope item.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown expectation or an out-of-range limit,
    /// and `storage_error` for SQLite failures.
    pub fn completeness(
        &self,
        conn: &Connection,
        query: &CompletenessQuery,
    ) -> Result<CompletenessDto> {
        let expectation = MemoryExpectation::parse(&query.expectation)?;
        if query.limit > MAX_ITEM_LIMIT {
            return Err(IwError::validation(
                "limit",
                format!("limit must be between 0 and {MAX_ITEM_LIMIT}"),
            ));
        }
        let overrides = expectation_overrides(&query.expectations)?;
        let settings = load_memory_settings(conn)?;
        let scope = scope_clause(query.audience);
        let items = load_items(conn, scope)?;
        let generations = load_generations(conn, query.embedding_available)?;
        let data = load_item_data(conn, scope, &items, &generations)?;
        let max_age = TimeDelta::days(i64::from(settings.integrity_check_max_age_days));

        let mut counts = UnitCountsDto::default();
        let mut reasons: BTreeMap<String, i64> = BTreeMap::new();
        let mut stale = false;
        let mut eligible_items = 0_i64;
        let mut complete_items = 0_i64;
        let mut details: Vec<CompletenessItemDto> = Vec::new();

        for item in &items {
            let Some(item_data) = data.get(&item.id) else {
                return Err(IwError::new(
                    ErrorCode::InternalError,
                    "completeness item data is incomplete",
                ));
            };
            let item_expectation = overrides.get(&item.id).copied().unwrap_or(expectation);
            let outcome = evaluate_item(
                item,
                item_data,
                &generations,
                item_expectation,
                query.as_of,
                max_age,
            );
            count_state(&mut counts, &outcome.states.source_persisted)?;
            count_state(&mut counts, &outcome.states.canonical_text)?;
            count_state(&mut counts, &outcome.states.classification)?;
            count_state(&mut counts, &outcome.states.fts)?;
            count_state(&mut counts, &outcome.states.vector)?;
            if outcome.eligible {
                eligible_items += 1;
            }
            if outcome.complete {
                complete_items += 1;
            }
            for (state, reason) in [
                (&outcome.states.source_persisted, &outcome.reasons[0]),
                (&outcome.states.canonical_text, &outcome.reasons[1]),
                (&outcome.states.classification, &outcome.reasons[2]),
                (&outcome.states.fts, &outcome.reasons[3]),
                (&outcome.states.vector, &outcome.reasons[4]),
            ] {
                if state.as_str() != UNKNOWN {
                    continue;
                }
                let code = reason_code(reason.as_deref());
                *reasons.entry(code).or_insert(0) += 1;
            }
            if outcome.details.source_persisted.freshness == "stale_check" {
                stale = true;
            }
            if query.include_items && (details.len() as u32) < query.limit {
                details.push(CompletenessItemDto {
                    item_id: item.id.clone(),
                    primary_type: item.primary_type.clone(),
                    expectation: item_expectation.as_str().to_owned(),
                    units: outcome.states,
                    unit_details: outcome.details,
                    item_complete: outcome.complete,
                    unknown_count: outcome.unknown_count,
                });
            }
        }

        let applicable_count =
            counts.succeeded + counts.pending + counts.failed + counts.unsupported;
        let known_success_rate = if applicable_count == 0 {
            None
        } else {
            Some(round_success_rate(
                counts.succeeded as f64 / applicable_count as f64,
            ))
        };
        let complete =
            applicable_count > 0 && counts.succeeded == applicable_count && counts.unknown == 0;
        let completion_state = if applicable_count == 0 {
            "not_applicable"
        } else if complete {
            "complete"
        } else {
            "incomplete"
        };
        Ok(CompletenessDto {
            units: counts,
            applicable_count,
            known_success_rate,
            complete,
            completion_state: completion_state.to_owned(),
            complete_item_count: complete_items,
            eligible_item_count: eligible_items,
            metadata_coverage: MetadataCoverageDto::no_schema(),
            business_plan_completion: None,
            expected_completion: None,
            items: details,
            as_of: format_utc_micros(query.as_of),
            time_zone: query.time_zone.name().to_owned(),
            algorithm_version: COMPLETENESS_ALGORITHM_VERSION.to_owned(),
            settings_hash: settings.settings_hash(),
            audience: query.audience.as_str().to_owned(),
            coverage: CoverageDto {
                state: if counts.unknown > 0 {
                    "partial"
                } else {
                    "full"
                }
                .to_owned(),
                unknown_count: counts.unknown,
                stale,
                reasons: reasons
                    .into_iter()
                    .map(|(code, count)| CoverageReasonDto { code, count })
                    .collect(),
            },
        })
    }
}

fn round_success_rate(value: f64) -> f64 {
    (value * 1_000_000.0).round() / 1_000_000.0
}

fn count_state(counts: &mut UnitCountsDto, state: &str) -> Result<()> {
    match state {
        SUCCEEDED => counts.succeeded += 1,
        PENDING => counts.pending += 1,
        FAILED => counts.failed += 1,
        UNSUPPORTED => counts.unsupported += 1,
        UNKNOWN => counts.unknown += 1,
        NOT_APPLICABLE => counts.not_applicable += 1,
        _ => {
            return Err(IwError::new(
                ErrorCode::InternalError,
                "completeness produced an unknown unit state",
            ))
        }
    }
    Ok(())
}

fn expectation_overrides(
    values: &HashMap<String, String>,
) -> Result<HashMap<String, MemoryExpectation>> {
    let mut overrides = HashMap::with_capacity(values.len());
    for (key, raw) in values {
        let item_id = Uuid::parse_str(key)
            .map_err(|_| IwError::validation("expectations", "expectations keys must be item ids"))?
            .to_string();
        let expectation = MemoryExpectation::parse_in(raw, "expectations")?;
        overrides.insert(item_id, expectation);
    }
    Ok(overrides)
}

fn reason_code(value: Option<&str>) -> String {
    match value {
        Some(value) if is_valid_reason_code(value) => value.to_owned(),
        _ => "unresolved_unknown".to_owned(),
    }
}

fn is_valid_reason_code(value: &str) -> bool {
    let mut characters = value.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphabetic() => {}
        _ => return false,
    }
    value.len() <= 64
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

// ---------------------------------------------------------------------------
// Internal aggregates
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ItemRow {
    id: String,
    primary_type: String,
    category: Option<String>,
    current_revision: i64,
}

#[derive(Debug, Clone, Default)]
struct GenerationState {
    index_generation: i64,
    index_status: Option<String>,
    shadow_index_building: bool,
    embedding_generation: i64,
    embedding_status: Option<String>,
    embedding_index_generation: i64,
    embedding_available: bool,
}

impl GenerationState {
    /// Whether the vector capability is expected at all.
    ///
    /// A generation that exists but whose provider became unavailable still
    /// counts as applicable: the design forbids using `not_applicable` to hide
    /// a broken vector index.
    fn vector_applicable(&self) -> bool {
        self.embedding_available || self.embedding_generation > 0
    }
}

#[derive(Debug, Clone)]
struct JobEvidence {
    status: String,
    error_code: Option<String>,
    revision: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default)]
struct AssetSummary {
    asset_count: i64,
    external: i64,
    reference: i64,
    missing_object_key: i64,
    unknown_mode: i64,
}

#[derive(Debug, Clone, Default)]
struct ItemData {
    document_exists: bool,
    document_has_text: bool,
    document_chars: i64,
    fts_present: bool,
    assets: AssetSummary,
    has_source: bool,
    chunks_total: i64,
    chunks_embedded: i64,
    check: Option<LatestCheck>,
    parse_job: Option<JobEvidence>,
    embed_job: Option<JobEvidence>,
}

struct ItemOutcome {
    states: CapabilityStatesDto,
    details: UnitDetailsDto,
    reasons: [Option<String>; 5],
    unknown_count: i64,
    complete: bool,
    eligible: bool,
}

struct JobOutcome {
    state: &'static str,
    reason: Option<&'static str>,
    blocked_reason: Option<&'static str>,
}

// ---------------------------------------------------------------------------
// Unit mapping
// ---------------------------------------------------------------------------

fn evaluate_item(
    item: &ItemRow,
    data: &ItemData,
    generations: &GenerationState,
    expectation: MemoryExpectation,
    as_of: DateTime<Utc>,
    max_age: TimeDelta,
) -> ItemOutcome {
    let (source_state, source_detail) = unit_source_persisted(data, as_of, max_age);
    let (canonical_state, canonical_detail) = unit_canonical_text(data, expectation);
    let (classification_state, classification_detail) =
        unit_classification(data, item, expectation);
    let (fts_state, fts_detail) = unit_fts(data, canonical_state.as_str(), expectation);
    let (vector_state, vector_detail) =
        unit_vector(data, canonical_state.as_str(), expectation, generations);

    let states = CapabilityStatesDto {
        source_persisted: source_state,
        canonical_text: canonical_state,
        classification: classification_state,
        fts: fts_state,
        vector: vector_state,
    };
    let reasons = [
        source_detail.reason.clone(),
        canonical_detail.reason.clone(),
        classification_detail.reason.clone(),
        fts_detail.reason.clone(),
        vector_detail.reason.clone(),
    ];
    let unknown_count = [
        &states.source_persisted,
        &states.canonical_text,
        &states.classification,
        &states.fts,
        &states.vector,
    ]
    .iter()
    .filter(|state| state.as_str() == UNKNOWN)
    .count() as i64;
    let applicable: Vec<&str> = [
        &states.source_persisted,
        &states.canonical_text,
        &states.classification,
        &states.fts,
        &states.vector,
    ]
    .iter()
    .map(|state| state.as_str())
    .filter(|state| *state != UNKNOWN && *state != NOT_APPLICABLE)
    .collect();
    let complete = !applicable.is_empty()
        && unknown_count == 0
        && applicable.iter().all(|state| *state == SUCCEEDED);
    let eligible = !applicable.is_empty();
    ItemOutcome {
        states,
        details: UnitDetailsDto {
            source_persisted: source_detail,
            canonical_text: canonical_detail,
            classification: classification_detail,
            fts: fts_detail,
            vector: vector_detail,
        },
        reasons,
        unknown_count,
        complete,
        eligible,
    }
}

fn attach_job(
    job_status: &mut Option<String>,
    error_code: &mut Option<String>,
    job: Option<&JobEvidence>,
) {
    if let Some(job) = job {
        *job_status = Some(job.status.clone());
        if let Some(code) = &job.error_code {
            *error_code = Some(code.clone());
        }
    }
}

fn map_job(job: &JobEvidence) -> JobOutcome {
    // The product is already known to be missing when this runs, so a
    // `succeeded` job means the product was lost or never committed.
    if job.revision.is_none() {
        // Legacy/custom idempotency keys cannot be bound to the current
        // revision; guessing could hide a stale success or failure.
        return JobOutcome {
            state: UNKNOWN,
            reason: Some("legacy_job_unbound"),
            blocked_reason: None,
        };
    }
    match job.status.as_str() {
        "queued" | "running" | "retry_wait" => JobOutcome {
            state: PENDING,
            reason: None,
            blocked_reason: None,
        },
        "cancelled" => JobOutcome {
            state: PENDING,
            reason: None,
            blocked_reason: Some("cancelled"),
        },
        "failed" => {
            if job
                .error_code
                .as_deref()
                .is_some_and(|code| UNSUPPORTED_FORMAT_CODES.contains(&code))
            {
                return JobOutcome {
                    state: UNSUPPORTED,
                    reason: Some("unsupported_format"),
                    blocked_reason: None,
                };
            }
            JobOutcome {
                state: FAILED,
                reason: Some("job_failed"),
                blocked_reason: None,
            }
        }
        "succeeded" => JobOutcome {
            state: FAILED,
            reason: Some("product_missing"),
            blocked_reason: None,
        },
        _ => JobOutcome {
            state: UNKNOWN,
            reason: Some("unknown_job_status"),
            blocked_reason: None,
        },
    }
}

fn unit_source_persisted(
    data: &ItemData,
    as_of: DateTime<Utc>,
    max_age: TimeDelta,
) -> (String, SourcePersistedDetailDto) {
    // Freshness is reported next to the stage state instead of becoming a
    // seventh state: `unknown` + `freshness=never|stale_check` means "we do not
    // know", never "it failed".
    let mut detail = SourcePersistedDetailDto {
        record_exists: true,
        availability_state: SUCCEEDED.to_owned(),
        checked_at: None,
        freshness: "fresh".to_owned(),
        asset_id: None,
        reason: None,
    };
    let assets = data.assets;
    if assets.unknown_mode > 0 {
        detail.availability_state = UNKNOWN.to_owned();
        detail.freshness = "never".to_owned();
        detail.reason = Some("unknown_storage_mode".to_owned());
        return (UNKNOWN.to_owned(), detail);
    }
    if assets.asset_count == 0 {
        if !data.has_source {
            // No source row and no asset: nothing in the authoritative
            // transaction proves the original source was persisted.
            detail.record_exists = false;
            detail.availability_state = UNKNOWN.to_owned();
            detail.freshness = "never".to_owned();
            detail.reason = Some("no_source_record".to_owned());
            return (UNKNOWN.to_owned(), detail);
        }
        // Text/URL captures register the source row (and the canonical text in
        // the same transaction); there is no external object to obsolesce, so
        // the registration itself is the persisted record.
        return (SUCCEEDED.to_owned(), detail);
    }
    if assets.missing_object_key > 0 {
        detail.record_exists = false;
        detail.availability_state = UNKNOWN.to_owned();
        detail.freshness = "never".to_owned();
        detail.reason = Some("missing_object_key".to_owned());
        return (UNKNOWN.to_owned(), detail);
    }
    if assets.reference > 0 && !data.has_source {
        // A reference asset is only resolvable through its source row (the path
        // lives there, not in the asset).
        detail.record_exists = false;
        detail.availability_state = UNKNOWN.to_owned();
        detail.freshness = "never".to_owned();
        detail.reason = Some("no_source_record".to_owned());
        return (UNKNOWN.to_owned(), detail);
    }
    if assets.external == 0 {
        // Every asset is inline: its bytes are in the authoritative database.
        return (SUCCEEDED.to_owned(), detail);
    }

    detail.asset_id = data.check.as_ref().and_then(|check| check.asset_id.clone());
    let Some(check) = &data.check else {
        detail.availability_state = UNKNOWN.to_owned();
        detail.freshness = "never".to_owned();
        detail.reason = Some("never_checked".to_owned());
        return (UNKNOWN.to_owned(), detail);
    };
    let Some(checked_at) = check.checked_at else {
        detail.availability_state = UNKNOWN.to_owned();
        detail.freshness = "never".to_owned();
        detail.reason = Some("never_checked".to_owned());
        return (UNKNOWN.to_owned(), detail);
    };
    detail.checked_at = Some(format_utc_micros(checked_at));
    if as_of - checked_at > max_age {
        detail.availability_state = UNKNOWN.to_owned();
        detail.freshness = "stale_check".to_owned();
        detail.reason = Some("stale_check".to_owned());
        return (UNKNOWN.to_owned(), detail);
    }
    match check.result.as_str() {
        "ok" => (SUCCEEDED.to_owned(), detail),
        other @ ("missing" | "hash_mismatch") => {
            detail.availability_state = FAILED.to_owned();
            detail.reason = Some(other.to_owned());
            (FAILED.to_owned(), detail)
        }
        // `error` means the verifier itself could not decide.
        _ => {
            detail.availability_state = UNKNOWN.to_owned();
            detail.reason = Some("check_error".to_owned());
            (UNKNOWN.to_owned(), detail)
        }
    }
}

fn unit_canonical_text(
    data: &ItemData,
    expectation: MemoryExpectation,
) -> (String, CanonicalTextDetailDto) {
    let mut detail = CanonicalTextDetailDto {
        document_exists: data.document_exists,
        canonical_text_chars: data.document_exists.then_some(data.document_chars),
        job_status: None,
        error_code: None,
        blocked_reason: None,
        reason: None,
    };
    if expectation == MemoryExpectation::ArchiveOnly {
        detail.reason = Some("archive_only".to_owned());
        return (NOT_APPLICABLE.to_owned(), detail);
    }
    attach_job(
        &mut detail.job_status,
        &mut detail.error_code,
        data.parse_job.as_ref(),
    );
    if data.document_exists && data.document_has_text {
        return (SUCCEEDED.to_owned(), detail);
    }
    if let Some(job) = &data.parse_job {
        let mapped = map_job(job);
        detail.reason = mapped.reason.map(str::to_owned);
        detail.blocked_reason = mapped.blocked_reason.map(str::to_owned);
        return (mapped.state.to_owned(), detail);
    }
    if data.document_exists {
        // A document row with no usable text is a definite missing product.
        detail.reason = Some("empty_canonical_text".to_owned());
        return (FAILED.to_owned(), detail);
    }
    detail.reason = Some("not_scheduled".to_owned());
    (UNKNOWN.to_owned(), detail)
}

fn unit_classification(
    data: &ItemData,
    item: &ItemRow,
    expectation: MemoryExpectation,
) -> (String, ClassificationDetailDto) {
    let mut detail = ClassificationDetailDto {
        category: item.category.clone(),
        job_status: None,
        error_code: None,
        blocked_reason: None,
        reason: None,
    };
    if expectation == MemoryExpectation::ArchiveOnly {
        detail.reason = Some("archive_only".to_owned());
        return (NOT_APPLICABLE.to_owned(), detail);
    }
    if let Some(category) = item.category.as_deref().filter(|value| !value.is_empty()) {
        if KNOWN_CATEGORIES.contains(&category) {
            return (SUCCEEDED.to_owned(), detail);
        }
        detail.reason = Some("unknown_category".to_owned());
        return (UNKNOWN.to_owned(), detail);
    }
    if !data.document_has_text {
        // Without canonical text there is nothing to classify yet.
        detail.reason = Some("canonical_text_missing".to_owned());
        return (UNKNOWN.to_owned(), detail);
    }
    attach_job(
        &mut detail.job_status,
        &mut detail.error_code,
        data.parse_job.as_ref(),
    );
    if let Some(job) = &data.parse_job {
        let mapped = map_job(job);
        detail.reason = mapped.reason.map(str::to_owned);
        detail.blocked_reason = mapped.blocked_reason.map(str::to_owned);
        return (mapped.state.to_owned(), detail);
    }
    detail.reason = Some("not_classified".to_owned());
    (FAILED.to_owned(), detail)
}

fn unit_fts(
    data: &ItemData,
    canonical_state: &str,
    expectation: MemoryExpectation,
) -> (String, FtsDetailDto) {
    // `documents_fts` is written in the same transaction as the canonical
    // document and is not scoped to an index generation (only `chunks_fts` is),
    // so no generation state is consulted here.
    let mut detail = FtsDetailDto {
        document_exists: data.document_exists,
        fts_row: data.fts_present,
        job_status: None,
        error_code: None,
        blocked_reason: None,
        reason: None,
        derived_from: None,
    };
    if expectation == MemoryExpectation::ArchiveOnly {
        detail.reason = Some("archive_only".to_owned());
        return (NOT_APPLICABLE.to_owned(), detail);
    }
    attach_job(
        &mut detail.job_status,
        &mut detail.error_code,
        data.parse_job.as_ref(),
    );
    if data.document_exists && data.fts_present {
        return (SUCCEEDED.to_owned(), detail);
    }
    if data.document_exists {
        if let Some(job) = &data.parse_job {
            if job.revision.is_some() {
                if is_active_job_status(&job.status) {
                    return (PENDING.to_owned(), detail);
                }
                if job.status == JobStatus::Cancelled.as_str() {
                    detail.blocked_reason = Some("cancelled".to_owned());
                    return (PENDING.to_owned(), detail);
                }
            }
        }
        // The canonical document exists but was never indexed: a definite gap.
        detail.reason = Some("fts_row_missing".to_owned());
        return (FAILED.to_owned(), detail);
    }
    if let Some(job) = &data.parse_job {
        let mapped = map_job(job);
        detail.reason = mapped.reason.map(str::to_owned);
        detail.blocked_reason = mapped.blocked_reason.map(str::to_owned);
        return (mapped.state.to_owned(), detail);
    }
    // FTS is derived from canonical text, so a missing text keeps the same
    // state instead of inventing a separate failure.
    detail.reason = Some("canonical_text_missing".to_owned());
    detail.derived_from = Some("canonical_text".to_owned());
    (canonical_state.to_owned(), detail)
}

fn unit_vector(
    data: &ItemData,
    canonical_state: &str,
    expectation: MemoryExpectation,
    generations: &GenerationState,
) -> (String, VectorDetailDto) {
    let mut detail = VectorDetailDto {
        provider_available: generations.embedding_available,
        embedding_generation: generations.embedding_generation,
        embedding_generation_status: generations.embedding_status.clone(),
        index_generation: generations.index_generation,
        chunk_count: data.chunks_total,
        embedded_chunk_count: data.chunks_embedded,
        job_status: None,
        error_code: None,
        blocked_reason: None,
        reason: None,
        derived_from: None,
    };
    if expectation == MemoryExpectation::ArchiveOnly {
        detail.reason = Some("archive_only".to_owned());
        return (NOT_APPLICABLE.to_owned(), detail);
    }
    if !generations.vector_applicable() {
        detail.reason = Some("vector_disabled".to_owned());
        return (NOT_APPLICABLE.to_owned(), detail);
    }
    let job = data.embed_job.as_ref();
    attach_job(&mut detail.job_status, &mut detail.error_code, job);
    if !generations.embedding_available {
        // Vectors were expected (a generation exists) but the provider is
        // unusable: a retry task keeps it pending, otherwise it is a failure.
        if let Some(job) = job {
            if job.revision.is_some() {
                if is_active_job_status(&job.status) {
                    return (PENDING.to_owned(), detail);
                }
                if job.status == JobStatus::Cancelled.as_str() {
                    detail.blocked_reason = Some("cancelled".to_owned());
                    return (PENDING.to_owned(), detail);
                }
            }
        }
        detail.reason = Some("embedding_unavailable".to_owned());
        return (FAILED.to_owned(), detail);
    }
    if generations.embedding_generation <= 0 {
        if let Some(job) = job {
            if job.revision.is_some() {
                if is_active_job_status(&job.status) {
                    return (PENDING.to_owned(), detail);
                }
                if job.status == JobStatus::Cancelled.as_str() {
                    detail.blocked_reason = Some("cancelled".to_owned());
                    return (PENDING.to_owned(), detail);
                }
                if job.status == JobStatus::Failed.as_str() {
                    detail.reason = Some("job_failed".to_owned());
                    return (FAILED.to_owned(), detail);
                }
            }
        }
        detail.reason = Some("vector_index_not_built".to_owned());
        return (PENDING.to_owned(), detail);
    }
    let Some(embedding_status) = generations.embedding_status.as_deref() else {
        detail.reason = Some("embedding_generation_missing".to_owned());
        return (UNKNOWN.to_owned(), detail);
    };
    if embedding_status == "failed" {
        detail.reason = Some("embedding_generation_failed".to_owned());
        return (FAILED.to_owned(), detail);
    }
    if embedding_status == "building" {
        detail.reason = Some("embedding_generation_building".to_owned());
        return (PENDING.to_owned(), detail);
    }
    if generations.embedding_index_generation != generations.index_generation {
        // The vectors were built from another chunk generation: unusable until
        // the embedding generation is rebuilt.
        detail.reason = Some("embedding_generation_stale".to_owned());
        return (PENDING.to_owned(), detail);
    }
    if data.chunks_total <= 0 {
        if !data.document_exists {
            detail.reason = Some("canonical_text_missing".to_owned());
            detail.derived_from = Some("canonical_text".to_owned());
            return (canonical_state.to_owned(), detail);
        }
        if generations.index_status.as_deref() == Some("failed") {
            detail.reason = Some("index_generation_failed".to_owned());
            return (FAILED.to_owned(), detail);
        }
        if generations.index_generation <= 0 {
            detail.reason = Some("chunk_index_missing".to_owned());
            return (FAILED.to_owned(), detail);
        }
        if generations.index_status.as_deref() == Some("building")
            || generations.shadow_index_building
        {
            detail.reason = Some("chunk_index_building".to_owned());
            return (PENDING.to_owned(), detail);
        }
        detail.reason = Some("chunks_missing".to_owned());
        return (FAILED.to_owned(), detail);
    }
    if data.chunks_embedded >= data.chunks_total {
        return (SUCCEEDED.to_owned(), detail);
    }
    // Partial coverage: a queued/running retry is pending work, a failed retry
    // is a failure, anything else is an outstanding backfill.
    if let Some(job) = job {
        if job.revision.is_some() {
            if is_active_job_status(&job.status) {
                return (PENDING.to_owned(), detail);
            }
            if job.status == JobStatus::Cancelled.as_str() {
                detail.blocked_reason = Some("cancelled".to_owned());
                return (PENDING.to_owned(), detail);
            }
            if job.status == JobStatus::Failed.as_str() {
                detail.reason = Some("job_failed".to_owned());
                return (FAILED.to_owned(), detail);
            }
        }
    }
    detail.reason = Some("chunks_pending".to_owned());
    (PENDING.to_owned(), detail)
}

fn is_active_job_status(status: &str) -> bool {
    JobStatus::ACTIVE
        .iter()
        .any(|active| active.as_str() == status)
}

// ---------------------------------------------------------------------------
// Batch loading (no per-item queries)
// ---------------------------------------------------------------------------

fn scope_clause(audience: MemoryAudience) -> &'static str {
    match audience {
        MemoryAudience::Cloud => {
            // Unknown cloud policy and private content fail closed: this
            // service cannot prove a separate private cloud grant, so it does
            // not disclose them even when the item policy says cloud_allowed.
            "i.deleted_at IS NULL AND i.security_level = 'normal' \
             AND i.cloud_policy = 'cloud_allowed'"
        }
        MemoryAudience::Local => {
            "i.deleted_at IS NULL AND i.security_level IN ('normal', 'private')"
        }
    }
}

fn load_items(conn: &Connection, scope: &str) -> Result<Vec<ItemRow>> {
    let sql = format!(
        "SELECT i.id, i.primary_type, i.category, i.current_revision FROM items i \
         WHERE {scope} ORDER BY i.created_at DESC, i.id DESC"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the completeness item list", &error))?;
    let rows = statement
        .query_map([], |row| {
            let primary_type: String = row.get(1)?;
            let category: Option<String> = row.get(2)?;
            Ok(ItemRow {
                id: row.get(0)?,
                primary_type: if primary_type.is_empty() {
                    "unknown".to_owned()
                } else {
                    primary_type
                },
                category: category.filter(|value| !value.is_empty()),
                current_revision: row.get(3)?,
            })
        })
        .map_err(|error| storage_error("failed to read the completeness item list", &error))?;
    let mut items = Vec::new();
    for row in rows {
        items.push(
            row.map_err(|error| storage_error("failed to read a completeness item row", &error))?,
        );
    }
    Ok(items)
}

fn load_documents(conn: &Connection, scope: &str) -> Result<HashMap<String, (bool, i64)>> {
    let sql = format!(
        "SELECT d.item_id, CASE WHEN trim(\
         d.canonical_text, ' ' || char(9) || char(10) || char(13)) = '' THEN 0 ELSE 1 END \
         AS has_text, length(d.canonical_text) AS text_chars \
         FROM documents d JOIN items i ON i.id = d.item_id \
         WHERE d.revision = i.current_revision AND {scope}"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the document map", &error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                (row.get::<_, i64>(1)? != 0, row.get::<_, i64>(2)?),
            ))
        })
        .map_err(|error| storage_error("failed to read the document map", &error))?;
    let mut documents = HashMap::new();
    for row in rows {
        let (item_id, value) =
            row.map_err(|error| storage_error("failed to read a document row", &error))?;
        documents.insert(item_id, value);
    }
    Ok(documents)
}

fn load_fts_items(conn: &Connection, scope: &str) -> Result<HashSet<String>> {
    // `documents` is unique per `(item_id, revision)`, so mapping FTS rows back
    // to the current revision yields at most one document per item.
    let sql = format!(
        "SELECT DISTINCT d.item_id FROM documents_fts f \
         JOIN documents d ON d.id = f.document_id \
         JOIN items i ON i.id = d.item_id \
         WHERE d.revision = i.current_revision AND {scope}"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the FTS map", &error))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| storage_error("failed to read the FTS map", &error))?;
    let mut items = HashSet::new();
    for row in rows {
        items.insert(row.map_err(|error| storage_error("failed to read an FTS item row", &error))?);
    }
    Ok(items)
}

fn load_assets(conn: &Connection, scope: &str) -> Result<HashMap<String, AssetSummary>> {
    let sql = format!(
        "SELECT a.item_id, COUNT(*) AS asset_count, \
         COALESCE(SUM(CASE WHEN a.storage_mode IN ('managed', 'reference') \
             THEN 1 ELSE 0 END), 0) AS external, \
         COALESCE(SUM(CASE WHEN a.storage_mode = 'reference' THEN 1 ELSE 0 END), 0) \
             AS reference_count, \
         COALESCE(SUM(CASE WHEN a.storage_mode = 'managed' AND a.object_key IS NULL \
             THEN 1 ELSE 0 END), 0) AS missing_key, \
         COALESCE(SUM(CASE WHEN a.storage_mode NOT IN ('inline', 'managed', 'reference') \
             THEN 1 ELSE 0 END), 0) AS unknown_mode \
         FROM assets a JOIN items i ON i.id = a.item_id \
         WHERE {scope} GROUP BY a.item_id"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the asset summary", &error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                AssetSummary {
                    asset_count: row.get(1)?,
                    external: row.get(2)?,
                    reference: row.get(3)?,
                    missing_object_key: row.get(4)?,
                    unknown_mode: row.get(5)?,
                },
            ))
        })
        .map_err(|error| storage_error("failed to read the asset summary", &error))?;
    let mut assets = HashMap::new();
    for row in rows {
        let (item_id, value) =
            row.map_err(|error| storage_error("failed to read an asset row", &error))?;
        assets.insert(item_id, value);
    }
    Ok(assets)
}

fn load_sources(conn: &Connection, scope: &str) -> Result<HashSet<String>> {
    let sql = format!(
        "SELECT DISTINCT s.item_id FROM sources s JOIN items i ON i.id = s.item_id WHERE {scope}"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the source map", &error))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| storage_error("failed to read the source map", &error))?;
    let mut items = HashSet::new();
    for row in rows {
        items.insert(
            row.map_err(|error| storage_error("failed to read a source item row", &error))?,
        );
    }
    Ok(items)
}

fn load_chunk_counts(
    conn: &Connection,
    scope: &str,
    generations: &GenerationState,
) -> Result<HashMap<String, i64>> {
    if generations.index_generation <= 0 {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT c.item_id, COUNT(*) AS total FROM chunks c \
         JOIN documents d ON d.id = c.document_id \
         JOIN items i ON i.id = c.item_id \
         WHERE c.generation = ?1 AND d.revision = i.current_revision AND {scope} \
         GROUP BY c.item_id"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the chunk counts", &error))?;
    let rows = statement
        .query_map([generations.index_generation], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|error| storage_error("failed to read the chunk counts", &error))?;
    let mut counts = HashMap::new();
    for row in rows {
        let (item_id, total) =
            row.map_err(|error| storage_error("failed to read a chunk count row", &error))?;
        counts.insert(item_id, total);
    }
    Ok(counts)
}

fn load_embedded_counts(
    conn: &Connection,
    scope: &str,
    generations: &GenerationState,
) -> Result<HashMap<String, i64>> {
    if generations.embedding_generation <= 0 || generations.index_generation <= 0 {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT c.item_id, COUNT(DISTINCT c.id) AS embedded \
         FROM chunk_embeddings e \
         JOIN chunks c ON c.id = e.chunk_id \
         JOIN documents d ON d.id = c.document_id \
         JOIN items i ON i.id = c.item_id \
         WHERE e.generation = ?1 AND c.generation = ?2 \
         AND d.revision = i.current_revision AND {scope} \
         GROUP BY c.item_id"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the embedded counts", &error))?;
    let rows = statement
        .query_map(
            [
                generations.embedding_generation,
                generations.index_generation,
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(|error| storage_error("failed to read the embedded counts", &error))?;
    let mut counts = HashMap::new();
    for row in rows {
        let (item_id, embedded) =
            row.map_err(|error| storage_error("failed to read an embedded count row", &error))?;
        counts.insert(item_id, embedded);
    }
    Ok(counts)
}

fn load_item_data(
    conn: &Connection,
    scope: &str,
    items: &[ItemRow],
    generations: &GenerationState,
) -> Result<HashMap<String, ItemData>> {
    if items.is_empty() {
        return Ok(HashMap::new());
    }
    let documents = load_documents(conn, scope)?;
    let fts_items = load_fts_items(conn, scope)?;
    let assets = load_assets(conn, scope)?;
    let sources = load_sources(conn, scope)?;
    let chunks = load_chunk_counts(conn, scope, generations)?;
    let embedded = load_embedded_counts(conn, scope, generations)?;
    let jobs = load_jobs(conn, scope, items, generations)?;
    let checked_items: Vec<String> = items
        .iter()
        .filter(|item| {
            assets
                .get(&item.id)
                .is_some_and(|summary| summary.external > 0)
        })
        .map(|item| item.id.clone())
        .collect();
    let checks = latest_checks(conn, &checked_items)?;

    let mut data = HashMap::with_capacity(items.len());
    for item in items {
        let document = documents.get(&item.id);
        data.insert(
            item.id.clone(),
            ItemData {
                document_exists: document.is_some(),
                document_has_text: document.is_some_and(|(has_text, _chars)| *has_text),
                document_chars: document.map_or(0, |(_has_text, chars)| *chars),
                fts_present: fts_items.contains(&item.id),
                assets: assets.get(&item.id).copied().unwrap_or_default(),
                has_source: sources.contains(&item.id),
                chunks_total: chunks.get(&item.id).copied().unwrap_or(0),
                chunks_embedded: embedded.get(&item.id).copied().unwrap_or(0),
                check: checks.get(&item.id).cloned(),
                parse_job: jobs.get(&(item.id.clone(), PARSE_JOB)).cloned(),
                embed_job: jobs.get(&(item.id.clone(), EMBED_JOB)).cloned(),
            },
        );
    }
    Ok(data)
}

fn load_jobs(
    conn: &Connection,
    scope: &str,
    items: &[ItemRow],
    generations: &GenerationState,
) -> Result<HashMap<(String, &'static str), JobEvidence>> {
    let revisions: HashMap<&str, i64> = items
        .iter()
        .map(|item| (item.id.as_str(), item.current_revision))
        .collect();
    let sql = format!(
        "SELECT j.id, j.item_id, j.type, j.status, j.error_code, j.idempotency_key, \
         j.created_at, j.updated_at, j.item_revision, j.index_generation, j.embedding_generation \
         FROM jobs j JOIN items i ON i.id = j.item_id \
         WHERE j.type IN ('parse_document', 'embed_document') AND {scope}"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the job evidence", &error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, Option<i64>>(9)?,
                row.get::<_, Option<i64>>(10)?,
            ))
        })
        .map_err(|error| storage_error("failed to read the job evidence", &error))?;
    let mut best: HashMap<(String, &'static str), (i64, i64, String, JobEvidence)> = HashMap::new();
    for row in rows {
        let raw = row.map_err(|error| storage_error("failed to read a job row", &error))?;
        let job_id = raw.0;
        let item_id = raw.1;
        let job_type = raw.2;
        let status = raw.3;
        let error_code = raw.4;
        let idempotency_key = raw.5;
        let created_at = raw.6;
        let updated_at = raw.7;
        let stored_revision = raw.8;
        let index_generation = raw.9;
        let embedding_generation = raw.10;
        let Some(current_revision) = revisions.get(item_id.as_str()).copied() else {
            continue;
        };
        let (capability, job_type) = match job_type.as_str() {
            PARSE_JOB => (PARSE_JOB, PARSE_JOB),
            EMBED_JOB => (EMBED_JOB, EMBED_JOB),
            _ => continue,
        };
        let revision = stored_revision
            .filter(|value| *value >= 1)
            .or_else(|| revision_from_key(job_type, &item_id, idempotency_key.as_deref()));
        if revision.is_some_and(|revision| revision != current_revision) {
            // A historical job never supplies evidence for the current revision.
            continue;
        }
        if index_generation.is_some_and(|generation| {
            generations.index_generation <= 0 || generation != generations.index_generation
        }) {
            continue;
        }
        if capability == EMBED_JOB
            && embedding_generation.is_some_and(|generation| {
                generations.embedding_generation <= 0
                    || generation != generations.embedding_generation
            })
        {
            continue;
        }
        let evidence = JobEvidence {
            status,
            error_code,
            revision,
        };
        let order = (created_at, updated_at, job_id);
        let key = (item_id, capability);
        match best.get(&key) {
            Some((best_created, best_updated, best_job_id, _evidence))
                if (order.0, order.1, &order.2) <= (*best_created, *best_updated, best_job_id) => {}
            _ => {
                best.insert(key, (order.0, order.1, order.2, evidence));
            }
        }
    }
    Ok(best
        .into_iter()
        .map(|(key, (_created, _updated, _job_id, evidence))| (key, evidence))
        .collect())
}

/// Recover the item revision from the documented default idempotency key.
///
/// Jobs v2 stores `item_revision` explicitly; the default key form
/// `<type>:<item_id>:r<revision>` is the only other provable source. A custom
/// key stays unbound and is reported as `unknown` instead of guessed.
fn revision_from_key(job_type: &str, item_id: &str, value: Option<&str>) -> Option<i64> {
    let value = value?;
    let prefix = format!("{job_type}:{item_id}:r");
    let suffix = value.strip_prefix(&prefix)?;
    if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let revision = suffix.parse::<i64>().ok()?;
    if revision >= 1 {
        Some(revision)
    } else {
        None
    }
}

fn load_generations(conn: &Connection, embedding_available: bool) -> Result<GenerationState> {
    let index_generation = iw_storage::index::active_generation(conn)?;
    let index_status = if index_generation > 0 {
        conn.query_row(
            "SELECT status FROM index_generations WHERE generation = ?1",
            [index_generation],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| storage_error("failed to read the index generation status", &error))?
    } else {
        None
    };
    let shadow_index_building = row_exists(
        conn,
        "SELECT 1 FROM index_generations WHERE status = 'building' LIMIT 1",
    )?;
    let pointer = metadata_int(conn, EMBEDDING_ACTIVE_KEY)?;
    let (embedding_generation, embedding_status, embedding_index_generation) = if pointer > 0 {
        // The stored pointer decides which embedding generation is active; a
        // missing row is reported as an unreadable generation instead of being
        // silently replaced with another one.
        match load_embedding_generation(conn, pointer)? {
            Some((status, index_generation)) => (pointer, Some(status), index_generation),
            None => (pointer, None, 0),
        }
    } else {
        // Like the storage layer, a missing pointer falls back to the newest
        // `ready` generation so a lost pointer cannot hide a usable index.
        match newest_ready_embedding_generation(conn)? {
            Some((generation, status, index_generation)) => {
                (generation, Some(status), index_generation)
            }
            None => (0, None, 0),
        }
    };
    Ok(GenerationState {
        index_generation,
        index_status,
        shadow_index_building,
        embedding_generation,
        embedding_status,
        embedding_index_generation,
        embedding_available,
    })
}

fn load_embedding_generation(conn: &Connection, generation: i64) -> Result<Option<(String, i64)>> {
    conn.query_row(
        "SELECT status, index_generation FROM embedding_generations WHERE generation = ?1",
        [generation],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
    )
    .optional()
    .map_err(|error| storage_error("failed to read the embedding generation", &error))
}

fn newest_ready_embedding_generation(conn: &Connection) -> Result<Option<(i64, String, i64)>> {
    conn.query_row(
        "SELECT generation, status, index_generation FROM embedding_generations \
         WHERE status = 'ready' ORDER BY generation DESC LIMIT 1",
        [],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
            ))
        },
    )
    .optional()
    .map_err(|error| storage_error("failed to read the newest embedding generation", &error))
}

fn metadata_int(conn: &Connection, key: &str) -> Result<i64> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM app_metadata WHERE key = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage_error("failed to read app_metadata", &error))?;
    Ok(raw
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(0)
        .max(0))
}

fn row_exists(conn: &Connection, sql: &str) -> Result<bool> {
    conn.query_row(sql, [], |_row| Ok(()))
        .optional()
        .map(|row| row.is_some())
        .map_err(|error| storage_error("failed to inspect memory state", &error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expectations_parse_and_list_every_value() {
        assert_eq!(
            MemoryExpectation::parse(" Archive_Only ").expect("parse"),
            MemoryExpectation::ArchiveOnly
        );
        let error = MemoryExpectation::parse("everything").expect_err("must reject");
        assert_eq!(error.details()["field"], "expectation");
        assert_eq!(
            error.details()["allowed"],
            json!(["semantic", "archive_only"])
        );
    }

    #[test]
    fn reason_codes_are_bounded_and_sanitised() {
        assert_eq!(reason_code(Some("stale_check")), "stale_check");
        assert_eq!(reason_code(Some("has space")), "unresolved_unknown");
        assert_eq!(reason_code(Some("1leading")), "unresolved_unknown");
        assert_eq!(reason_code(Some("")), "unresolved_unknown");
        assert_eq!(reason_code(None), "unresolved_unknown");
        assert_eq!(reason_code(Some(&"a".repeat(64))), "a".repeat(64));
        assert_eq!(reason_code(Some(&"a".repeat(65))), "unresolved_unknown");
    }

    #[test]
    fn success_rates_are_rounded_to_six_places() {
        assert_eq!(round_success_rate(7.0 / 8.0), 0.875);
        assert_eq!(round_success_rate(13.0 / 15.0), 0.866_667);
        assert_eq!(round_success_rate(1.0 / 3.0), 0.333_333);
    }

    #[test]
    fn vector_is_applicable_when_a_generation_exists() {
        let unavailable = GenerationState {
            embedding_available: false,
            embedding_generation: 0,
            ..GenerationState::default()
        };
        assert!(!unavailable.vector_applicable());
        let existing = GenerationState {
            embedding_available: false,
            embedding_generation: 3,
            ..GenerationState::default()
        };
        assert!(existing.vector_applicable());
        let provider_only = GenerationState {
            embedding_available: true,
            ..GenerationState::default()
        };
        assert!(provider_only.vector_applicable());
    }
}
