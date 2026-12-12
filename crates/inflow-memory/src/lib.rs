//! Persistent-memory domain contracts and privacy-safe projection building blocks.
//!
//! M6 reuses the existing memory tables and job queue. No code in this crate
//! duplicates authoritative document content or bypasses the core facade.
//!
//! The crate root exposes a deliberately narrow, curated name set: consumers
//! should import from the re-exports below instead of from module paths.
//! [`contracts`] and [`events`] remain public modules because they are addressed
//! by path; other public modules are internals the memory service still resolves
//! through the crate root, and every other module is a crate-internal building
//! block. Widening this surface is an explicit API decision, not an
//! implementation detail.
//!
//! | module | responsibility |
//! | --- | --- |
//! | [`contracts`] | memory enums, `iwmem1.` refs, subject/algorithm contracts |
//! | `settings` | `app_metadata.memory_settings` v1 load/merge/save/invalidation |
//! | `timezones` | zone resolution, DST-safe local calendar windows, RFC3339 |
//! | `events` | explicit behaviour events, replay/burst/query privacy |
//! | `outbox` | transactional change feed and projection checkpoints |
//! | `demands` | rebuildable 7/30/90-day demand projection and state machine |
//! | `composition` | 7-measurement composition totals and dimension buckets |
//! | `completeness` | current item × 5-capability completeness and coverage |
//! | `integrity` | recorded physical-availability observations for items |
//! | `entry_store` | current entry projection plus complete semantic revisions |
//! | `evidence` | single-source evidence links, strict policy and staleness |
//! | `entries` | trusted entry service: create/feedback/find/read/forget |
//! | `session_preferences` | session-end candidate preferences (opt-in, bounded, evidence-linked, candidate-only) |
//! | `confirmations` | one-time target-bound confirmation tokens |
//! | `suppression` | forget-suppression matching, writing and release |
//! | `suppression_key` | local HMAC signing-key helpers for suppressions |
//! | `snapshots` | day/month snapshots: building → ready switch, reads, retention |
//! | `context` | bounded, permission-filtered automatic Agent context |
//! | `status` | cross-module `memory_status` aggregation |
//! | `jobs` | `memory_bootstrap/rebuild/verify/cleanup` job handlers |
//!
//! `composition`, `completeness` and `integrity` only read authoritative rows
//! (plus the recorded integrity observations); they never probe a path, hash an
//! object or write a projection. Behaviour learning stays opt-in and off by
//! default.

pub mod confirmations;
pub mod contracts;
pub mod demands;
pub mod entries;
pub mod entry_store;
pub mod events;
pub mod service;
pub mod session_preferences;
pub mod suppression;
pub mod suppression_key;

pub(crate) mod completeness;
pub(crate) mod composition;
pub(crate) mod context;
pub(crate) mod evidence;
pub(crate) mod integrity;
pub(crate) mod jobs;
pub(crate) mod outbox;
pub(crate) mod settings;
pub(crate) mod snapshots;
pub(crate) mod status;
pub(crate) mod timezones;

pub use completeness::{
    CompletenessDto, CompletenessItemDto, CompletenessQuery, CompletenessService,
    DEFAULT_ITEM_LIMIT, MAX_ITEM_LIMIT,
};
pub use composition::{
    CompositionBucketDto, CompositionDto, CompositionOverviewDto, CompositionOverviewQuery,
    CompositionQuery, CompositionService, CompositionTotalsDto, CoverageDto, CoverageReasonDto,
    HASH_SIZE_CONFLICT, SOURCE_NOT_APPLICABLE, UNKNOWN_BUCKET,
};
pub use integrity::{latest_checks, record_check};

pub use context::{ContextBuilder, ContextDto, ContextQuery, MAX_EXCERPT_CHARS};
pub use jobs::{
    cleanup_memory, run_maintenance, verify_items, MaintenanceMode, MemoryBootstrapHandler,
    MemoryCleanupHandler, MemoryJobClock, MemoryRebuildHandler, MemoryVerifyHandler,
    MAX_DEMAND_REFRESH, MAX_VERIFY_ITEMS,
};
pub use snapshots::{
    overview_scope, overview_scope_hash, MemorySnapshotKind, OverviewAggregates, OverviewBuild,
    SnapshotBegin, SnapshotDto, SnapshotKey, SnapshotService, DEFAULT_LATEST_LIMIT,
    MAX_SNAPSHOT_LIMIT, MAX_SNAPSHOT_PAYLOAD_BYTES, SUPERSEDED_REASON,
};
pub use status::{MemoryStatusDto, MemoryStatusService, JOB_STATUSES, STATUS_SNAPSHOT_LIMIT};

pub use confirmations::{
    ConfirmationBinding, ConfirmationConsume, ConfirmationRequest, ConfirmationService,
    DEFAULT_CONFIRMATION_TTL_SECONDS,
};
pub use entries::{
    bump_permission_epoch, permission_epoch, EntryCreate, EntryFeedback, EntryService, EntryUpdate,
    FindQuery, ForgetRequest, MemoryAuditOutcome, ReadQuery, ReleaseSuppression,
    RequestConfirmation, AUDIT_DETAIL_KEYS, PERMISSION_EPOCH_KEY,
};
pub use entry_store::{subject_filter, EntryChanges, EntrySnapshot, EntryStore, NewEntry};
pub use evidence::EvidenceRequest;
pub use suppression::{SuppressionIdentity, SuppressionStore};

pub use contracts::{
    canonical_json, encode_ref, sha256_hex, subject_hash, subject_json, MemoryAudience,
    MemoryEventType, MemoryEvidenceState, MemoryFeedbackAction, MemoryGranularity, MemoryIntent,
    MemoryKind, MemoryRef, MemoryStatus, CONTEXT_ALGORITHM_VERSION, DEMAND_ALGORITHM_VERSION,
    ENTRY_ALGORITHM_VERSION, SNAPSHOT_ALGORITHM_VERSION,
};
pub use demands::{
    demand_suppression_signature, DemandEntry, DemandIdentity, DemandItemDto, DemandListDto,
    DemandListQuery, DemandProjector, DemandWindowDto,
};
pub use events::{
    observation_started_at, EventDto, EventListQuery, EventRequest, MemoryEventService,
    SUPPRESSION_KEY_FILENAME,
};
pub use outbox::{
    MemoryOutbox, MemoryOutboxStatus, OutboxAppend, MEMORY_PROJECTIONS, PROJECTION_COMPOSITION,
    PROJECTION_DEMANDS,
};
pub use service::{MemoryFindQuery, MemoryRebuildRequest, MemoryService, MemoryUpsertRequest};
pub use session_preferences::{SessionLabel, SessionPreferenceOutcome, SessionPreferenceRequest};
pub use settings::{
    apply_memory_settings_update, load_memory_settings, memory_settings_payload,
    merge_memory_settings, save_memory_settings, HighFrequencyThresholds, MemorySettings,
    MEMORY_SETTINGS_KEY,
};
pub use timezones::{
    active_day_count, format_utc_micros, local_day, local_to_utc, parse_utc_micros,
    previous_window_bounds, resolve_time_zone, utc_subtract_days, window_bounds, MemoryTimeZone,
};
