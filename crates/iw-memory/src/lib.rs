//! Persistent-memory domain contracts and privacy-safe projection building blocks.
//!
//! M6 reuses the existing memory tables and job queue. No code in this crate
//! duplicates authoritative document content or bypasses the core facade.
//!
//! | module | responsibility |
//! | --- | --- |
//! | [`contracts`] | memory enums, `iwmem1.` refs, subject/algorithm contracts |
//! | [`settings`] | `app_metadata.memory_settings` v1 load/merge/save/invalidation |
//! | [`timezones`] | zone resolution, DST-safe local calendar windows, RFC3339 |
//! | [`events`] | explicit behaviour events, replay/burst/query privacy |
//! | [`outbox`] | transactional change feed and projection checkpoints |
//! | [`demands`] | rebuildable 7/30/90-day demand projection and state machine |
//! | [`composition`] | 7-measurement composition totals and dimension buckets |
//! | [`completeness`] | current item × 5-capability completeness and coverage |
//! | [`integrity`] | recorded physical-availability observations for items |
//! | [`entry_store`] | current entry projection plus complete semantic revisions |
//! | [`evidence`] | single-source evidence links, strict policy and staleness |
//! | [`entries`] | trusted entry service: create/feedback/find/read/forget |
//! | [`confirmations`] | one-time target-bound confirmation tokens |
//! | [`suppression`] | forget-suppression matching, writing and release |
//! | [`suppression_key`] | local HMAC signing-key helpers for suppressions |
//! | [`snapshots`] | day/month snapshots: building → ready switch, reads, retention |
//! | [`context`] | bounded, permission-filtered automatic Agent context |
//! | [`status`] | cross-module `memory_status` aggregation |
//! | [`jobs`] | `memory_bootstrap/rebuild/verify/cleanup` job handlers |
//!
//! `composition`, `completeness` and `integrity` only read authoritative rows
//! (plus the recorded integrity observations); they never probe a path, hash an
//! object or write a projection. Behaviour learning stays opt-in and off by
//! default.

pub mod completeness;
pub mod composition;
pub mod confirmations;
pub mod context;
pub mod contracts;
pub mod demands;
pub mod entries;
pub mod entry_store;
pub mod events;
pub mod evidence;
pub mod integrity;
pub mod jobs;
pub mod outbox;
pub mod service;
pub mod settings;
pub mod snapshots;
pub mod status;
pub mod suppression;
pub mod suppression_key;
pub mod timezones;

pub use completeness::{
    CanonicalTextDetailDto, CapabilityStatesDto, ClassificationDetailDto, CompletenessDto,
    CompletenessItemDto, CompletenessQuery, CompletenessService, FtsDetailDto, MemoryExpectation,
    MetadataCoverageDto, SourcePersistedDetailDto, UnitCountsDto, UnitDetailsDto, VectorDetailDto,
    DEFAULT_ITEM_LIMIT, MAX_ITEM_LIMIT,
};
pub use composition::{
    CompositionBucketDto, CompositionDimension, CompositionDto, CompositionOverviewDto,
    CompositionOverviewQuery, CompositionQuery, CompositionRangeDto, CompositionService,
    CompositionTotalsDto, CoverageDto, CoverageReasonDto, HASH_SIZE_CONFLICT,
    SOURCE_NOT_APPLICABLE, UNKNOWN_BUCKET,
};
pub use integrity::{latest_checks, record_check, LatestCheck, CHECK_RESULTS};

pub use context::{
    ContextBuilder, ContextDto, ContextEntryDto, ContextQuery, CANDIDATE_POOL_LIMIT,
    MAX_EXCERPT_CHARS,
};
pub use jobs::{
    cleanup_memory, run_maintenance, verify_items, CleanupReport, MaintenanceMode,
    MaintenanceReport, MemoryBootstrapHandler, MemoryCleanupHandler, MemoryJobClock,
    MemoryRebuildHandler, MemoryVerifyHandler, VerifyReport, MAINTENANCE_ACTOR, MAX_DEMAND_REFRESH,
    MAX_VERIFY_ITEMS, VERIFY_HASH_SUPPORTED,
};
pub use snapshots::{
    coverage_json, memory_row_counts, overview_scope, overview_scope_hash, MemorySnapshotKind,
    OverviewAggregates, OverviewBuild, SnapshotBegin, SnapshotDto, SnapshotKey, SnapshotService,
    DEFAULT_LATEST_LIMIT, MAX_SNAPSHOT_LIMIT, MAX_SNAPSHOT_PAYLOAD_BYTES,
    SNAPSHOT_BUILD_FAILED_CODE, SUPERSEDED_REASON,
};
pub use status::{
    AuditStatusDto, CollectionStatusDto, IntegrityStatusDto, JobBucketDto, JobLatestDto,
    MemoryStatusDto, MemoryStatusService, OutboxStatusDto, ProjectionStatusDto, SnapshotStatusDto,
    JOB_STATUSES, MEMORY_JOB_PREFIX, STATUS_SNAPSHOT_LIMIT,
};

pub use confirmations::{
    entry_confirmation_target, ConfirmationBinding, ConfirmationConsume, ConfirmationRequest,
    ConfirmationService, ConsumedConfirmation, IssuedConfirmation, CONFIRMATION_OPERATIONS,
    CONFIRMATION_TARGET_KINDS, DEFAULT_CONFIRMATION_TTL_SECONDS, MAX_ACTION_ID_CHARS,
    MAX_CONFIRMATION_SCOPES, MAX_CONFIRMATION_SCOPE_CHARS, MAX_CONFIRMATION_TTL_SECONDS,
    MAX_TARGET_ID_CHARS,
};
pub use entries::{
    bump_permission_epoch, micros_timestamp, permission_epoch, record_audit, timestamp_micros,
    AuditRecord, EntryCreate, EntryFeedback, EntryService, EntryUpdate, FindQuery, ForgetRequest,
    MemoryAuditOutcome, ReadQuery, ReleaseSuppression, RequestConfirmation, AUDIT_DETAIL_KEYS,
    CURSOR_TTL_SECONDS, FIND_ORDER, MAX_CURSOR_SCOPE_CHARS, MAX_FIND_QUERY_CHARS,
    MEMORY_AUDIT_OPERATIONS, PERMISSION_EPOCH_KEY, PERMISSION_EPOCH_UPDATED_KEY,
};
pub use entry_store::{
    normalize_content, normalize_title, subject_filter, EntryChanges, EntrySnapshot, EntryStore,
    NewEntry, MAX_ACTOR_CHARS, MAX_CHANGE_REASON_CHARS,
};
pub use evidence::{
    strictest_cloud_policy, strictest_security_level, EvidenceEvaluation, EvidenceLink,
    EvidenceReason, EvidenceRequest, EvidenceStore, EvidenceVerdict, EVIDENCE_TYPES,
    SOURCE_CHANGE_REASONS,
};
pub use suppression::{
    canonical_subject, identity_semantic_key, ForgetSuppression, StoredSuppression,
    SuppressionIdentity, SuppressionStore, DEMAND_SEMANTIC_PREFIX, FORGET_REASON_CODE,
};
pub use suppression_key::{
    compute_signature, create_suppression, delete_suppression, key_id_for, semantic_key_hash,
    signature_with_key, suppression_exists, suppression_payload, suppression_signature,
    verification_key, verify_stored_suppressions, ReleasedSuppression, SuppressionHit,
    SuppressionSignature, MAX_SUPPRESSION_ALGORITHM_VERSION_CHARS,
    MAX_SUPPRESSION_REASON_CODE_CHARS,
};

pub use contracts::{
    canonical_json, classify_intent, decode_ref, encode_ref, entry_content_hash,
    normalize_subject_filters, sha256_hex, subject_hash, subject_json, MemoryAudience,
    MemoryCapability, MemoryCoverage, MemoryEventType, MemoryEvidenceState, MemoryFeedbackAction,
    MemoryGranularity, MemoryIntent, MemoryKind, MemoryReadMode, MemoryRef, MemorySnapshotState,
    MemoryStatus, MemoryUnitState, COMPLETENESS_ALGORITHM_VERSION, COMPOSITION_ALGORITHM_VERSION,
    COMPOSITION_METRICS, CONTEXT_ALGORITHM_VERSION, DEMAND_ALGORITHM_VERSION,
    ENTRY_ALGORITHM_VERSION, EVENT_ALGORITHM_VERSION, MEMORY_REF_PREFIX,
    SNAPSHOT_ALGORITHM_VERSION, SUPPRESSION_ALGORITHM_VERSION,
};
pub use demands::{
    demand_suppression_signature, DemandApplyFailure, DemandApplyReport, DemandEntry,
    DemandFailure, DemandIdentity, DemandItemDto, DemandListDto, DemandListQuery, DemandProjector,
    DemandRebuildReport, DemandSuppressionSignature, DemandWindowDto, ACTIVITY_ACTIVE,
    ACTIVITY_ARCHIVED, ACTIVITY_CANDIDATE, ACTIVITY_CONFIRMED_ASSERTION, ACTIVITY_REJECTED,
    ACTIVITY_STALE, ACTIVITY_SUPPRESSED, DEFAULT_DEMAND_LIMIT, DEMAND_BACKFILL_STATUS_NONE,
    DEMAND_WINDOWS, MAX_DEMAND_LIMIT, MAX_REFRESH_LIMIT, REASON_ARCHIVE, REASON_DEMOTE,
    REASON_PROMOTION, REASON_REVIVE,
};
pub use events::{
    load_or_create_suppression_key, observation_started_at, read_suppression_key, EventDto,
    EventListQuery, EventRequest, MemoryEventService, SuppressionKey, DEFAULT_LIST_LIMIT,
    MAX_IDENTIFIER_LENGTH, MAX_LIST_LIMIT, MAX_QUERY_TEXT_LENGTH, OBSERVATION_STARTED_KEY,
    SUPPRESSION_KEY_FILENAME,
};
pub use outbox::{
    MemoryOutbox, MemoryOutboxStatus, OutboxAppend, OutboxRow, OutboxStats, MEMORY_PROJECTIONS,
    PROJECTION_COMPLETENESS, PROJECTION_COMPOSITION, PROJECTION_CONTEXT, PROJECTION_DEMANDS,
    PROJECTION_ENTRIES,
};
pub use service::{
    MemoryFindQuery, MemoryRebuildRequest, MemoryService, MemoryServiceClock, MemoryUpsertRequest,
    DEFAULT_AUDIT_LIMIT, MAX_AUDIT_LIMIT, SERVICE_MAX_FIND_LIMIT, SERVICE_MAX_READ_LIMIT,
};
pub use settings::{
    apply_memory_settings_update, load_memory_settings, memory_settings_payload,
    merge_memory_settings, save_memory_settings, HighFrequencyThresholds, MemorySettings,
    SettingsUpdate, MEMORY_SETTINGS_KEY, MEMORY_SETTINGS_VERSION,
};
pub use timezones::{
    active_day_count, format_utc_micros, local_day, local_to_utc, local_wall_time,
    parse_utc_micros, previous_window_bounds, resolve_time_zone, truncate_micros,
    utc_subtract_days, window_bounds, MemoryTimeZone, MAX_WINDOW_DAYS,
};
