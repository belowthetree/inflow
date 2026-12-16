//! The single persistent-memory facade every caller uses.
//!
//! This module is the only entry point external code needs: the Rust core, the
//! Agent read port, and (from M7) the CLI/MCP/desktop transports all call
//! [`MemoryService`] and never touch SQL or an individual projector. The facade
//! owns:
//!
//! * audience resolution: local by default, `cloud` fails closed because the
//!   public surface never supplies a trusted model-routing grant;
//! * `read_mode` semantics: a `snapshot` read with no matching ready snapshot
//!   returns an explicit `bootstrap` marker and never silently switches to a
//!   live computation;
//! * transaction boundaries for writes (settings, events, entries, feedback,
//!   forget, rebuild) and the mutation of paging cursors;
//! * delegation to the composition, completeness, demand, entry, event,
//!   snapshot, status, context, confirmation and maintenance modules.
//!
//! Every method takes the shared [`Db`] the facade was built with; sub-services
//! receive the caller's connection/transaction, so one request keeps one
//! consistent snapshot and one write is all-or-nothing. Returned payloads are
//! JSON-safe `serde_json::Value` maps shaped like the Python facade: no content,
//! path, query text, suppression signature or one-time token is ever fabricated
//! into a diagnostic field.
//!
//! ## Behaviour learning (on by default)
//!
//! A fresh library collects behaviour: `demand_collection_enabled` defaults to
//! `true`, so `record_event` persists events and creates the local signing key
//! on first use. Users can opt out (`update_memory_settings`
//! `{"demand_collection_enabled": false}`); while it is off `record_event` is a
//! no-op and creates no local signing key. A library that explicitly stored
//! `false` stays off.
//! `store_query_text` is a separate opt-in and stays off by default; without it
//! the normalised query hash is compared in-memory only and the text itself is
//! never stored.
//! The facade never infers subjects from free text and never records an
//! internal/derived call on its own.
//!
//! ## Session-end candidate preferences (off by default)
//!
//! `session_preference_candidates` is a separate opt-in. When it is enabled a
//! caller may hand the labels of the entries an answer cited to
//! [`MemoryService::propose_session_preferences`]; the facade creates at most
//! three deterministic, evidence-linked `candidate` preferences (rule origin,
//! derived) after a session with two or more persisted turns. Candidates never
//! enter context or retrieval until the user confirms them, and a forgotten
//! label is skipped.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use serde::Serialize;
use serde_json::{json, Map, Value};

use inflow_domain::enums::{ActorKind, CloudPolicy, JobType, SecurityLevel};
use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_jobs::models::Job;
use inflow_jobs::queue::JobQueue;
use inflow_storage::db::{read_metadata, Db};
use inflow_storage::objects::ObjectStore;

use crate::completeness::{CompletenessQuery, CompletenessService};
use crate::composition::{CompositionOverviewQuery, CompositionService, CoverageDto};
use crate::context::{ContextBuilder, ContextQuery};
use crate::contracts::{
    MemoryAudience, MemoryFeedbackAction, MemoryIntent, MemoryKind, MemoryReadMode, MemoryStatus,
    DEFAULT_FIND_LIMIT, MAX_FIND_LIMIT, MAX_READ_LIMIT, SNAPSHOT_ALGORITHM_VERSION,
};
use crate::demands::{DemandListQuery, DemandProjector};
use crate::entries::{
    micros_timestamp, permission_epoch, record_audit, AuditRecord, EntryCreate, EntryFeedback,
    EntryService, EntryUpdate, FindQuery, ForgetRequest, MemoryAuditOutcome, ReadQuery,
    RequestConfirmation, AUDIT_DETAIL_KEYS,
};
use crate::events::{EventDto, EventRequest, MemoryEventService};
use crate::outbox::{MemoryOutbox, OutboxAppend};
use crate::session_preferences::{
    propose_session_preferences_in, SessionPreferenceOutcome, SessionPreferenceRequest,
};
use crate::settings::{
    apply_memory_settings_update, load_memory_settings, memory_settings_payload,
    MEMORY_SETTINGS_KEY,
};
use crate::snapshots::{overview_scope, OverviewAggregates, OverviewBuild, SnapshotService};
use crate::status::MemoryStatusService;
use crate::timezones::{format_utc_micros, resolve_time_zone, truncate_micros};

/// Injected clock used by tests; production reads the system clock.
pub type MemoryServiceClock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Largest `find` page accepted by the facade (mirrors [`crate::MAX_FIND_LIMIT`]).
pub const SERVICE_MAX_FIND_LIMIT: u32 = MAX_FIND_LIMIT;
/// Largest `read` page accepted by the facade.
pub const SERVICE_MAX_READ_LIMIT: u32 = MAX_READ_LIMIT;
/// Largest audit page accepted by [`MemoryService::audit`].
pub const MAX_AUDIT_LIMIT: u32 = 500;
/// Default audit page (matches the Python facade).
pub const DEFAULT_AUDIT_LIMIT: u32 = 50;

fn default_clock() -> MemoryServiceClock {
    Arc::new(inflow_domain::validate::utc_now)
}

/// Filters for one [`MemoryService::find`] call.
///
/// Wire-shaped primitives: each enum is parsed (and rejected) inside the facade
/// with its stable field name, so a transport never needs a second decoder.
#[derive(Debug, Clone)]
pub struct MemoryFindQuery {
    pub kind: Option<String>,
    pub status: Option<String>,
    pub origin: Option<String>,
    pub intent: Option<String>,
    pub query: Option<String>,
    pub subject: Vec<JsonMap>,
    pub pinned: Option<bool>,
    pub derived: Option<bool>,
    pub limit: u32,
    pub cursor: Option<String>,
    pub audience: String,
}

impl Default for MemoryFindQuery {
    fn default() -> Self {
        Self {
            kind: None,
            status: None,
            origin: None,
            intent: None,
            query: None,
            subject: Vec::new(),
            pinned: None,
            derived: None,
            limit: DEFAULT_FIND_LIMIT,
            cursor: None,
            audience: "local".to_owned(),
        }
    }
}

/// Input for one [`MemoryService::upsert`] call.
///
/// `kind`/`title`/`content` are always required (the Python facade requires the
/// same three); `entry_id` switches the call to a correction and then
/// `expected_revision` becomes mandatory.
///
/// [`MemoryService::upsert_agent`] takes the same shape but only ever creates:
/// a supplied `entry_id` is rejected and `expected_revision` is ignored.
#[derive(Debug, Clone)]
pub struct MemoryUpsertRequest {
    pub kind: String,
    pub title: String,
    pub content: String,
    pub intent: Option<String>,
    pub subject: Option<Vec<JsonMap>>,
    pub entry_id: Option<String>,
    pub expected_revision: Option<u32>,
    pub actor: String,
}

impl Default for MemoryUpsertRequest {
    fn default() -> Self {
        Self {
            kind: String::new(),
            title: String::new(),
            content: String::new(),
            intent: None,
            subject: None,
            entry_id: None,
            expected_revision: None,
            actor: "user".to_owned(),
        }
    }
}

/// Input for one [`MemoryService::rebuild`] call.
#[derive(Debug, Clone)]
pub struct MemoryRebuildRequest {
    /// `bootstrap`, `current` or `snapshots`.
    pub mode: String,
    /// Release the target suppression first (needs `suppression_id` + token).
    pub include_forgotten: bool,
    pub suppression_id: Option<String>,
    pub confirmation_token: Option<String>,
    pub actor: String,
}

impl Default for MemoryRebuildRequest {
    fn default() -> Self {
        Self {
            mode: "current".to_owned(),
            include_forgotten: false,
            suppression_id: None,
            confirmation_token: None,
            actor: "system".to_owned(),
        }
    }
}

/// The one persistent-memory facade.
///
/// Cheap to clone: the database handle, object store and clock are shared
/// `Arc`s. Holding a clone never exposes a connection to the caller.
#[derive(Clone)]
pub struct MemoryService {
    db: Arc<Db>,
    data_dir: PathBuf,
    objects: Option<ObjectStore>,
    clock: MemoryServiceClock,
}

impl MemoryService {
    /// Open the facade over one database and application data directory.
    ///
    /// Ensures the durable outbox checkpoints exist in one short transaction,
    /// like the Python service constructor. The data directory is only used for
    /// the local suppression HMAC key and the context builder; the facade never
    /// creates it itself.
    ///
    /// # Errors
    ///
    /// `storage_error` when the database cannot be written; the caller decides
    /// whether a core can start without persistent memory.
    pub fn new(db: Arc<Db>, data_dir: impl Into<PathBuf>) -> Result<Self> {
        let now = truncate_micros(inflow_domain::validate::utc_now());
        db.write(|tx| MemoryOutbox.ensure_checkpoints(tx, now))?;
        Ok(Self {
            db,
            data_dir: data_dir.into(),
            objects: None,
            clock: default_clock(),
        })
    }

    /// Replace the clock (tests use a fixed instant).
    #[must_use]
    pub fn with_clock(mut self, clock: MemoryServiceClock) -> Self {
        self.clock = clock;
        self
    }

    /// Bind the object store used by `memory_verify`.
    #[must_use]
    pub fn with_objects(mut self, objects: ObjectStore) -> Self {
        self.objects = Some(objects);
        self
    }

    /// The application data directory this facade was built with.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn now(&self) -> DateTime<Utc> {
        truncate_micros((self.clock)())
    }

    fn at(&self, value: Option<DateTime<Utc>>) -> DateTime<Utc> {
        value.map(truncate_micros).unwrap_or_else(|| self.now())
    }

    fn entries(&self) -> EntryService {
        EntryService::new(&self.data_dir)
    }

    // ------------------------------------------------------------------
    // Settings
    // ------------------------------------------------------------------

    /// The non-sensitive settings payload plus `defaults` and the permission
    /// epoch. `defaults=true` means no `memory_settings` row was ever saved.
    pub fn settings(&self) -> Result<Value> {
        self.db.read(settings_payload)
    }

    /// Atomically merge a partial settings update and return the new payload.
    ///
    /// The update is validated before it is persisted; enabling learning never
    /// backfills history. A successful update writes one audit row, marks every
    /// readable snapshot stale, invalidates every paging cursor and appends one
    /// outbox row in the same transaction.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown setting, an empty patch or an invalid
    /// value; storage errors from the single transaction.
    pub fn update_settings(&self, patch: &Value, actor: &str) -> Result<Value> {
        let now = self.now();
        self.db.write(|tx| {
            let current = load_memory_settings(tx)?;
            apply_memory_settings_update(tx, &current, patch, actor, now).map(|_update| ())
        })?;
        self.settings()
    }

    // ------------------------------------------------------------------
    // Behaviour capture
    // ------------------------------------------------------------------

    /// Record one explicit top-level action; `None` while learning is disabled.
    ///
    /// Disabled learning is not an error and writes nothing at all (not even
    /// the local HMAC key). The DTO never contains `query_text` or the burst
    /// fingerprint.
    ///
    /// # Errors
    ///
    /// `memory_action_conflict` when the same `action_id` was replayed with a
    /// different payload; `memory_invalid_query` for an invalid/secret payload.
    pub fn record_event(&self, request: &EventRequest) -> Result<Option<EventDto>> {
        let now = self.now();
        self.db.write(|tx| {
            let settings = load_memory_settings(tx)?;
            MemoryEventService::new(&self.data_dir).record(tx, request, &settings, now)
        })
    }

    // ------------------------------------------------------------------
    // Reads
    // ------------------------------------------------------------------

    /// The dashboard overview: `snapshot` (never silently live) or explicit
    /// `live`. Cloud audience requires a grant the public surface never has.
    pub fn overview(
        &self,
        read_mode: &str,
        audience: &str,
        as_of: Option<DateTime<Utc>>,
    ) -> Result<Value> {
        let audience = resolve_audience(audience)?;
        let mode = MemoryReadMode::parse(read_mode)?;
        let now = self.at(as_of);
        self.db.snapshot(|conn| {
            let settings = load_memory_settings(conn)?;
            match mode {
                MemoryReadMode::Snapshot => {
                    SnapshotService.read_overview(conn, &settings, audience, now)
                }
                MemoryReadMode::Live => {
                    live_overview(conn, &self.data_dir, &settings, audience, now)
                }
            }
        })
    }

    /// Real-time composition of the authoritative tables for one dimension.
    pub fn composition(
        &self,
        dimension: &str,
        from_time: Option<DateTime<Utc>>,
        to_time: Option<DateTime<Utc>>,
        include_deleted: bool,
        audience: &str,
        as_of: Option<DateTime<Utc>>,
    ) -> Result<Value> {
        let audience = resolve_audience(audience)?;
        let now = self.at(as_of);
        self.db.snapshot(|conn| {
            let settings = load_memory_settings(conn)?;
            let zone = resolve_time_zone(&settings.time_zone)?;
            let query = crate::CompositionQuery {
                dimension: dimension.to_owned(),
                as_of: now,
                time_zone: zone,
                from_time,
                to_time,
                audience,
                include_deleted,
            };
            let dto = CompositionService.composition(conn, &query)?;
            let mut value = to_json(&dto)?;
            insert_field(
                &mut value,
                "permission_epoch",
                json!(permission_epoch(conn)?),
            );
            Ok(value)
        })
    }

    /// Processing/availability completeness over the authoritative tables.
    pub fn completeness(
        &self,
        expectation: Option<&str>,
        include_items: bool,
        limit: u32,
        audience: &str,
        as_of: Option<DateTime<Utc>>,
    ) -> Result<Value> {
        let audience = resolve_audience(audience)?;
        let now = self.at(as_of);
        self.db.snapshot(|conn| {
            let settings = load_memory_settings(conn)?;
            let zone = resolve_time_zone(&settings.time_zone)?;
            let mut query = CompletenessQuery::new(now, zone);
            query.audience = audience;
            query.expectation = expectation.unwrap_or("semantic").to_owned();
            query.include_items = include_items;
            query.limit = limit;
            let dto = CompletenessService.completeness(conn, &query)?;
            let mut value = to_json(&dto)?;
            insert_field(
                &mut value,
                "permission_epoch",
                json!(permission_epoch(conn)?),
            );
            Ok(value)
        })
    }

    /// The 7/30/90-day demand projection list.
    pub fn demands(
        &self,
        windows: &[u32],
        limit: u32,
        audience: &str,
        as_of: Option<DateTime<Utc>>,
    ) -> Result<Value> {
        let _audience = resolve_audience(audience)?;
        let now = self.at(as_of);
        self.db.snapshot(|conn| {
            let settings = load_memory_settings(conn)?;
            let query = DemandListQuery {
                windows: windows.to_vec(),
                limit,
                status: None,
            };
            let dto =
                DemandProjector::new(&self.data_dir).list_demands(conn, &settings, &query, now)?;
            let mut value = to_json(&dto)?;
            insert_field(
                &mut value,
                "permission_epoch",
                json!(permission_epoch(conn)?),
            );
            Ok(value)
        })
    }

    /// Structured, literal, keyset-paged entry search.
    ///
    /// The call writes one short-lived server-side cursor (when another page
    /// exists), so it uses the writer connection rather than a read snapshot;
    /// the cursor itself is opaque and carries no raw query or filter material.
    pub fn find(&self, request: &MemoryFindQuery) -> Result<Value> {
        let audience = resolve_audience(&request.audience)?;
        let now = self.now();
        let kind = request.kind.as_deref().map(MemoryKind::parse).transpose()?;
        let status = request
            .status
            .as_deref()
            .map(MemoryStatus::parse)
            .transpose()?;
        let origin = request
            .origin
            .as_deref()
            .map(|value| ActorKind::parse(value, "origin"))
            .transpose()?;
        let intent = request
            .intent
            .as_deref()
            .map(MemoryIntent::parse)
            .transpose()?;
        self.db.write(|tx| {
            let settings = load_memory_settings(tx)?;
            let query = FindQuery {
                kind,
                status,
                origin,
                intent,
                query: request.query.as_deref(),
                subject: Some(request.subject.as_slice()),
                pinned: request.pinned,
                derived: request.derived,
                limit: request.limit,
                cursor: request.cursor.as_deref(),
                audience,
            };
            self.entries().find(tx, &query, &settings, now)
        })
    }

    /// Read one bounded page of a revision-bound `iwmem1.` reference.
    pub fn read(&self, reference: &str, offset: u32, limit: u32, audience: &str) -> Result<Value> {
        let audience = resolve_audience(audience)?;
        let now = self.now();
        self.db.snapshot(|conn| {
            let query = ReadQuery {
                reference,
                offset,
                limit,
                audience,
            };
            self.entries().read(conn, &query, now)
        })
    }

    /// The complete redacted diagnostic status payload.
    pub fn status(&self) -> Result<Value> {
        let now = self.now();
        self.db.read(|conn| {
            let settings = load_memory_settings(conn)?;
            let dto = MemoryStatusService.status(conn, &settings, now)?;
            to_json(&dto)
        })
    }

    /// The bounded, permission-filtered automatic Agent context.
    ///
    /// A free-text question is deliberately not turned into a subject: only the
    /// explicit intent and structured filters narrow the candidates. An
    /// unverifiable suppression set fails closed (empty partial coverage).
    pub fn context(
        &self,
        _question: Option<&str>,
        intent: Option<&str>,
        subject: &[JsonMap],
        audience: &str,
        max_entries: Option<u32>,
        max_chars: Option<u32>,
    ) -> Result<Value> {
        let audience = resolve_audience(audience)?;
        let intent = intent.map(MemoryIntent::parse).transpose()?;
        self.db.snapshot(|conn| {
            let settings = load_memory_settings(conn)?;
            let builder = ContextBuilder::new(&self.data_dir);
            let query = ContextQuery {
                intent,
                subject: subject.to_vec(),
                audience,
                max_entries,
                max_chars,
            };
            let payload = builder.build(conn, &settings, &query)?;
            to_json(&payload)
        })
    }

    /// Recent redacted audit rows, newest first.
    pub fn audit(&self, limit: u32, operation: Option<&str>) -> Result<Value> {
        if limit == 0 || limit > MAX_AUDIT_LIMIT {
            return Err(IwError::validation(
                "limit",
                format!("limit must be 1-{MAX_AUDIT_LIMIT}"),
            ));
        }
        self.db.read(|conn| audit_rows(conn, limit, operation))
    }

    // ------------------------------------------------------------------
    // Writes
    // ------------------------------------------------------------------

    /// Create a trusted user entry, or correct an existing one.
    ///
    /// A new `note` starts active (an explicit assertion); preferences and
    /// demands start as candidates until the user confirms them. A correction
    /// requires `expected_revision` and is rejected before any write when it is
    /// stale. Every create also asks the durable queue for one bounded rebuild
    /// (best effort: the semantic write must never fail because the queue is
    /// unavailable).
    pub fn upsert(&self, request: &MemoryUpsertRequest) -> Result<Value> {
        let now = self.now();
        let actor = request.actor.trim().to_owned();
        let intent = request
            .intent
            .as_deref()
            .map(MemoryIntent::parse)
            .transpose()?;
        let kind = MemoryKind::parse(&request.kind)?;
        self.db.write(|tx| {
            let service = self.entries();
            if let Some(entry_id) = request.entry_id.as_deref() {
                let expected = request.expected_revision.ok_or_else(|| {
                    IwError::new(
                        ErrorCode::MemoryInvalidQuery,
                        "expected_revision is required when updating an entry",
                    )
                    .with_detail("field", "expected_revision")
                })?;
                let update = EntryUpdate {
                    entry_id,
                    expected_revision: expected,
                    title: Some(&request.title),
                    content: Some(&request.content),
                    intent,
                    subject: request.subject.as_deref(),
                    actor: &actor,
                };
                return service.update(tx, &update, now);
            }
            let status = if kind == MemoryKind::Note {
                MemoryStatus::Active
            } else {
                MemoryStatus::Candidate
            };
            let mut create = EntryCreate::new(kind, &request.title, &request.content);
            create.intent = intent;
            if let Some(subject) = request.subject.as_deref() {
                create.subject = subject;
            }
            create.status = status;
            create.actor = &actor;
            let created = service.create(tx, &create, now)?;
            request_rebuild_job(tx, now);
            Ok(created)
        })
    }

    /// Create one agent-authored entry; an agent can never correct an existing
    /// one.
    ///
    /// The entry is always a `candidate` written with `origin = agent`, the safe
    /// `normal` / `local_only` policy and `is_derived = false`, so it stays out of
    /// every context and retrieval surface until the user confirms it. Title and
    /// content normalisation, the suppression check, the same-transaction
    /// outbox/audit rows and the bounded rebuild request are shared with
    /// [`Self::upsert`]. `expected_revision` is meaningless (there is nothing to
    /// revise) and is ignored; a supplied `entry_id` is rejected before any write
    /// because an agent may not modify an existing entry.
    ///
    /// # Errors
    ///
    /// `memory_invalid_query` for a supplied `entry_id`, a demand/unknown kind or
    /// an invalid intent; `validation_error` for an empty/oversized title or
    /// content; `memory_suppressed` when the identity was forgotten; storage
    /// errors from the single transaction.
    pub fn upsert_agent(&self, request: &MemoryUpsertRequest) -> Result<Value> {
        if request.entry_id.is_some() {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "an agent may only create a new memory entry",
            )
            .with_detail("field", "entry_id"));
        }
        let now = self.now();
        let actor = request.actor.trim().to_owned();
        let intent = request
            .intent
            .as_deref()
            .map(MemoryIntent::parse)
            .transpose()?;
        let kind = MemoryKind::parse(&request.kind)?;
        self.db.write(|tx| {
            let mut create = EntryCreate::new(kind, &request.title, &request.content);
            create.intent = intent;
            if let Some(subject) = request.subject.as_deref() {
                create.subject = subject;
            }
            create.status = MemoryStatus::Candidate;
            create.origin = ActorKind::Agent;
            create.security_level = SecurityLevel::Normal;
            create.cloud_policy = CloudPolicy::LocalOnly;
            create.actor = &actor;
            let created = self.entries().create(tx, &create, now)?;
            request_rebuild_job(tx, now);
            Ok(created)
        })
    }

    /// Propose bounded session-end candidate preferences.
    ///
    /// Off by default (`memory_settings.session_preference_candidates`). While
    /// the gate is closed, or the session has fewer than two persisted user
    /// turns, the call writes nothing and reports a stable `skipped_reason`.
    /// Otherwise at most three labels with at least two cited entries become
    /// `candidate` preferences built from a deterministic template plus one
    /// `message` evidence link; a repeated call for the same semantic identity
    /// only re-links that (idempotent) evidence. The title/body never contain
    /// query text, model answers or cited entry content, and candidates stay out
    /// of context and retrieval until the user confirms them.
    ///
    /// # Errors
    ///
    /// Storage errors from the single all-or-nothing transaction; labels with an
    /// unsupported subject type or fewer than two cited entries are ignored.
    pub fn propose_session_preferences(
        &self,
        request: &SessionPreferenceRequest,
    ) -> Result<SessionPreferenceOutcome> {
        self.propose_session_preferences_for_locale(request, inflow_domain::Locale::ZhCn)
    }

    /// Variant of [`Self::propose_session_preferences`] formatting deterministic candidate
    /// titles and descriptions in `locale`.
    pub fn propose_session_preferences_for_locale(
        &self,
        request: &SessionPreferenceRequest,
        locale: inflow_domain::Locale,
    ) -> Result<SessionPreferenceOutcome> {
        let now = self.now();
        self.db
            .write(|tx| propose_session_preferences_in(tx, &self.data_dir, request, now, locale))
    }

    /// Apply trusted `confirm` / `reject` / `pin` / `unpin`.
    pub fn feedback(
        &self,
        entry_id: &str,
        action: &str,
        expected_revision: u32,
        actor: &str,
    ) -> Result<Value> {
        let action = MemoryFeedbackAction::parse(action)?;
        let now = self.now();
        self.db.write(|tx| {
            let request = EntryFeedback {
                entry_id,
                action,
                expected_revision,
                actor,
            };
            self.entries().feedback(tx, &request, now)
        })
    }

    /// Issue one target-bound one-time confirmation token.
    ///
    /// The token is returned to the caller by design (it is the proof of
    /// intent); it is stored only as a hash and never appears in any audit row,
    /// status DTO or error message.
    pub fn request_confirmation(
        &self,
        operation: &str,
        target_id: Option<&str>,
        expected_revision: Option<u32>,
        audience: &str,
    ) -> Result<Value> {
        let audience = resolve_audience(audience)?;
        let now = self.now();
        self.db.write(|tx| {
            let request = RequestConfirmation {
                operation,
                target_id,
                expected_revision,
                action_id: None,
                audience,
                ttl_seconds: crate::DEFAULT_CONFIRMATION_TTL_SECONDS,
                binding: crate::ConfirmationBinding::default(),
            };
            self.entries().request_confirmation(tx, &request, now)
        })
    }

    /// Hard-delete one memory entry after consuming its one-time token.
    ///
    /// A durable suppression is written first and authoritative tables are
    /// never touched; the same semantic content cannot be recreated afterwards
    /// without an explicit suppression release.
    pub fn forget(
        &self,
        entry_id: &str,
        expected_revision: u32,
        confirmation_token: &str,
        actor: &str,
        audience: &str,
    ) -> Result<Value> {
        let audience = resolve_audience(audience)?;
        let now = self.now();
        self.db.write(|tx| {
            let settings = load_memory_settings(tx)?;
            let request = ForgetRequest {
                entry_id,
                expected_revision,
                token: confirmation_token,
                audience,
                actor,
                binding: crate::ConfirmationBinding::default(),
            };
            self.entries().forget(tx, &request, &settings, now)
        })
    }

    /// Delete every retained behaviour event and every demand derived from
    /// them after consuming a one-time token.
    ///
    /// One transaction: the token is consumed before anything is deleted, the
    /// derived demand entries are hard-deleted with their revisions/evidence/
    /// windows, user-authored entries are kept, and no suppression is written
    /// (new behaviour can derive a fresh demand). Ready snapshots become stale,
    /// every paging cursor is invalidated and the demand checkpoint advances so
    /// the next read starts from the empty event history. The audit row records
    /// counts only.
    ///
    /// # Errors
    ///
    /// `validation_error` for an empty token;
    /// `memory_confirmation_required` for an unknown, expired or already-used
    /// token; storage errors from the single transaction.
    pub fn clear_behavior_history(&self, confirmation_token: &str) -> Result<Value> {
        let now = self.now();
        self.db.write(|tx| {
            let settings = load_memory_settings(tx)?;
            self.entries()
                .clear_behavior_history(tx, confirmation_token, &settings, now)
        })
    }

    /// Rebuild the derived projections and publish one overview snapshot.
    ///
    /// `bootstrap`/`current` refresh the retained demand projection (bounded);
    /// `snapshots` only rebuilds the published aggregates. `include_forgotten`
    /// releases exactly one target-bound suppression after consuming its
    /// one-time token, and never restores deleted content.
    ///
    /// # Errors
    ///
    /// `memory_invalid_query` for an unknown mode or a missing suppression
    /// target/token; `memory_confirmation_required` for a bad token; storage and
    /// snapshot errors (a failed publication is reported, never hidden behind a
    /// fake success).
    pub fn rebuild(&self, request: &MemoryRebuildRequest) -> Result<Value> {
        let mode = request.mode.trim().to_ascii_lowercase();
        if !matches!(mode.as_str(), "bootstrap" | "current" | "snapshots") {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "mode must be bootstrap, current, or snapshots",
            )
            .with_detail("field", "mode"));
        }
        let now = self.now();
        let actor = request.actor.trim().to_owned();
        let released = self.db.write(|tx| {
            let mut released = Value::Null;
            if request.include_forgotten {
                let suppression_id = request.suppression_id.as_deref().ok_or_else(|| {
                    IwError::new(
                        ErrorCode::MemoryInvalidQuery,
                        "releasing a suppression needs suppression_id and confirmation_token",
                    )
                    .with_detail("field", "suppression_id")
                })?;
                let token = request.confirmation_token.as_deref().ok_or_else(|| {
                    IwError::new(
                        ErrorCode::MemoryInvalidQuery,
                        "releasing a suppression needs suppression_id and confirmation_token",
                    )
                    .with_detail("field", "suppression_id")
                })?;
                let release = crate::ReleaseSuppression {
                    suppression_id,
                    token,
                    audience: MemoryAudience::Local,
                    actor: &actor,
                    binding: crate::ConfirmationBinding::default(),
                };
                released = self.entries().release_suppression(tx, &release, now)?;
            }
            let operation = if mode == "bootstrap" {
                "bootstrap"
            } else {
                "rebuild"
            };
            record_audit(
                tx,
                AuditRecord {
                    operation,
                    actor: &actor,
                    outcome: MemoryAuditOutcome::Ok,
                    target_kind: Some("memory_scope"),
                    target_id: Some("global"),
                    details: &json_map([("operation", json!(mode.clone()))]),
                    now,
                },
            )?;
            let stats = MemoryOutbox.stats(tx)?;
            let mut payload = Map::new();
            payload.insert("mode".to_owned(), json!(mode));
            let mut watermark = Map::new();
            watermark.insert("outbox_sequence".to_owned(), json!(stats.head_sequence));
            MemoryOutbox.append(
                tx,
                OutboxAppend {
                    aggregate_type: "memory_scope",
                    aggregate_id: "global",
                    operation: "rebuild",
                    payload: Some(&payload),
                    watermark: Some(&watermark),
                },
                now,
            )?;
            Ok(released)
        })?;
        let mut recomputed = Value::Null;
        if mode != "snapshots" {
            recomputed = self.db.write(|tx| {
                let settings = load_memory_settings(tx)?;
                let projector = DemandProjector::new(&self.data_dir);
                let report = if mode == "bootstrap" {
                    projector.rebuild(tx, &settings, now)?
                } else {
                    projector.refresh_all(tx, &settings, now, crate::MAX_DEMAND_REFRESH)?
                };
                to_json(&report)
            })?;
        }
        let snapshot = self.build_snapshot(now)?;
        Ok(json!({
            "mode": mode,
            "released_suppression": released,
            "recomputed": recomputed,
            "snapshot": snapshot,
            "audience": "local",
        }))
    }

    // ------------------------------------------------------------------
    // Background jobs
    // ------------------------------------------------------------------

    /// Execute one already-claimed durable memory job.
    ///
    /// This is the facade seam behind the four real `JobHandler`s: core
    /// registers those handlers in its worker pass, while a caller that holds a
    /// claimed job (for example a CLI one-shot) can execute it here.
    ///
    /// # Errors
    ///
    /// A non-memory job type is `validation_error`; the maintenance functions
    /// report their own stable errors (for example `memory_disabled` when
    /// `memory_verify` has no object store bound).
    pub fn run_job(&self, job: &Job) -> Result<Value> {
        let now = self.now();
        match job.job_type() {
            JobType::MemoryBootstrap => {
                let report = crate::run_maintenance(
                    &self.db,
                    &self.data_dir,
                    crate::MaintenanceMode::Bootstrap,
                    now,
                    Some(job.id()),
                    None,
                )?;
                to_json(&report)
            }
            JobType::MemoryRebuild => {
                let report = crate::run_maintenance(
                    &self.db,
                    &self.data_dir,
                    crate::MaintenanceMode::Rebuild,
                    now,
                    Some(job.id()),
                    None,
                )?;
                to_json(&report)
            }
            JobType::MemoryVerify => {
                let report = crate::verify_items(
                    &self.db,
                    self.objects.as_ref(),
                    now,
                    crate::MAX_VERIFY_ITEMS,
                    Some(job.id()),
                )?;
                to_json(&report)
            }
            JobType::MemoryCleanup => {
                let report = crate::cleanup_memory(&self.db, now, Some(job.id()))?;
                to_json(&report)
            }
            other => Err(IwError::validation(
                "job_type",
                format!("'{}' is not a memory job type", other.as_str()),
            )),
        }
    }

    // ------------------------------------------------------------------
    // Snapshot assembly
    // ------------------------------------------------------------------

    /// Compute the overview aggregates on one read snapshot, then publish them
    /// in one write transaction so readers only ever see a complete payload.
    fn build_snapshot(&self, now: DateTime<Utc>) -> Result<Value> {
        let inputs = self.db.snapshot(|conn| {
            let settings = load_memory_settings(conn)?;
            let zone = resolve_time_zone(&settings.time_zone)?;
            let composition = CompositionService.overview(
                conn,
                &CompositionOverviewQuery {
                    as_of: now,
                    time_zone: zone.clone(),
                    audience: MemoryAudience::Local,
                },
            )?;
            let mut completeness_query = CompletenessQuery::new(now, zone.clone());
            completeness_query.include_items = false;
            let completeness = CompletenessService.completeness(conn, &completeness_query)?;
            let demands = DemandProjector::new(&self.data_dir).list_demands(
                conn,
                &settings,
                &DemandListQuery {
                    windows: Vec::new(),
                    limit: 10,
                    status: None,
                },
                now,
            )?;
            Ok((zone, composition, completeness, demands))
        })?;
        let (zone, composition, completeness, demands) = inputs;
        self.db.write(|tx| {
            let settings = load_memory_settings(tx)?;
            let scope = overview_scope();
            let aggregates = OverviewAggregates {
                composition: &composition,
                completeness: &completeness,
                demands: &demands,
            };
            let build = OverviewBuild {
                settings: &settings,
                audience: MemoryAudience::Local,
                granularity: crate::MemoryGranularity::Day,
                time_zone: &zone,
                scope: &scope,
                aggregates,
                now,
            };
            let dto = SnapshotService.build_overview(tx, &build)?;
            to_json(&dto)
        })
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Resolve the public audience. Cloud reads always require a trusted grant that
/// this surface never carries, so they fail closed with a stable code.
fn resolve_audience(value: &str) -> Result<MemoryAudience> {
    let audience = MemoryAudience::parse(value)?;
    if audience == MemoryAudience::Cloud {
        return Err(IwError::new(
            ErrorCode::MemoryCloudDenied,
            "cloud audience requires a trusted model-routing grant",
        )
        .with_detail("reason", "cloud_audience_requires_trusted_grant"));
    }
    Ok(audience)
}

fn settings_payload(conn: &Connection) -> Result<Value> {
    let stored = read_metadata(conn, MEMORY_SETTINGS_KEY)?;
    let settings = load_memory_settings(conn)?;
    let mut payload = memory_settings_payload(&settings);
    insert_field(&mut payload, "defaults", json!(stored.is_none()));
    insert_field(
        &mut payload,
        "permission_epoch",
        json!(permission_epoch(conn)?),
    );
    Ok(payload)
}

fn live_overview(
    conn: &Connection,
    data_dir: &Path,
    settings: &crate::MemorySettings,
    audience: MemoryAudience,
    now: DateTime<Utc>,
) -> Result<Value> {
    let zone = resolve_time_zone(&settings.time_zone)?;
    let composition = CompositionService.overview(
        conn,
        &CompositionOverviewQuery {
            as_of: now,
            time_zone: zone.clone(),
            audience,
        },
    )?;
    let mut completeness_query = CompletenessQuery::new(now, zone.clone());
    completeness_query.audience = audience;
    completeness_query.include_items = false;
    let completeness = CompletenessService.completeness(conn, &completeness_query)?;
    let demands = DemandProjector::new(data_dir).list_demands(
        conn,
        settings,
        &DemandListQuery {
            windows: Vec::new(),
            limit: 10,
            status: None,
        },
        now,
    )?;
    let counts = row_counts(conn)?;
    let coverage = live_coverage(&composition.coverage, &completeness.coverage);
    Ok(json!({
        "read_mode": "live",
        "state": "live",
        "snapshot_id": Value::Null,
        "as_of": format_utc_micros(now),
        "period_start": Value::Null,
        "period_end": Value::Null,
        "granularity": Value::Null,
        "time_zone": zone.name(),
        "audience": audience.as_str(),
        "algorithm_version": SNAPSHOT_ALGORITHM_VERSION,
        "settings_hash": settings.settings_hash(),
        "permission_epoch": permission_epoch(conn)?,
        "source_watermark": SnapshotService.source_watermark(conn)?,
        "composition": {
            "totals": composition.totals,
            "by_primary_type": composition.by_primary_type,
            "by_storage_mode": composition.by_storage_mode,
        },
        "completeness": to_json(&completeness)?,
        "demands": to_json(&demands)?,
        "counts": counts,
        "coverage": coverage,
    }))
}

fn live_coverage(composition: &CoverageDto, completeness: &CoverageDto) -> Value {
    let mut state = "full";
    let mut reasons: Vec<Value> = Vec::new();
    for coverage in [composition, completeness] {
        if coverage.state == "partial" {
            state = "partial";
            for reason in &coverage.reasons {
                reasons.push(json!({"code": reason.code, "count": reason.count}));
            }
        }
    }
    json!({
        "state": state,
        "unknown_count": completeness.unknown_count,
        "stale": false,
        "reasons": reasons,
    })
}

fn row_counts(conn: &Connection) -> Result<Value> {
    const COUNTED: [(&str, &str); 4] = [
        ("entries", "memory_entries"),
        ("events", "memory_events"),
        ("demands", "memory_demands"),
        ("suppressions", "memory_suppressions"),
    ];
    let mut counts = Map::new();
    for (key, table) in COUNTED {
        let total: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .map_err(|error| IwError::storage(format!("failed to count {table}: {error}")))?;
        counts.insert(key.to_owned(), json!(total));
    }
    Ok(Value::Object(counts))
}

struct StoredAuditRow {
    id: String,
    operation: String,
    actor: String,
    outcome: String,
    target_kind: Option<String>,
    target_id: Option<String>,
    details_json: String,
    created_at: i64,
}

fn audit_rows(conn: &Connection, limit: u32, operation: Option<&str>) -> Result<Value> {
    let sql = match operation {
        Some(_) => {
            "SELECT id, operation, actor, outcome, target_kind, target_id, details_json, \
             created_at FROM memory_audit WHERE operation = ?1 \
             ORDER BY created_at DESC, id DESC LIMIT ?2"
        }
        None => {
            "SELECT id, operation, actor, outcome, target_kind, target_id, details_json, \
             created_at FROM memory_audit ORDER BY created_at DESC, id DESC LIMIT ?1"
        }
    };
    let mut statement = conn.prepare(sql).map_err(|error| {
        IwError::storage(format!("failed to prepare the memory audit query: {error}"))
    })?;
    let map_row = |row: &rusqlite::Row<'_>| {
        Ok(StoredAuditRow {
            id: row.get(0)?,
            operation: row.get(1)?,
            actor: row.get(2)?,
            outcome: row.get(3)?,
            target_kind: row.get(4)?,
            target_id: row.get(5)?,
            details_json: row.get(6)?,
            created_at: row.get(7)?,
        })
    };
    let rows: Vec<StoredAuditRow> = if let Some(operation) = operation {
        statement
            .query_map(params![operation, i64::from(limit)], map_row)
            .map_err(|error| {
                IwError::storage(format!("failed to read memory audit rows: {error}"))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| {
                IwError::storage(format!("failed to decode memory audit rows: {error}"))
            })?
    } else {
        statement
            .query_map(params![i64::from(limit)], map_row)
            .map_err(|error| {
                IwError::storage(format!("failed to read memory audit rows: {error}"))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| {
                IwError::storage(format!("failed to decode memory audit rows: {error}"))
            })?
    };
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        entries.push(json!({
            "id": row.id,
            "operation": row.operation,
            "actor": row.actor,
            "outcome": row.outcome,
            "target_kind": row.target_kind,
            "target_id": row.target_id,
            "details": sanitize_audit_details(&row.details_json),
            "created_at": micros_timestamp(row.created_at)?,
        }));
    }
    let count = entries.len();
    Ok(json!({"entries": entries, "count": count}))
}

fn sanitize_audit_details(encoded: &str) -> Value {
    let parsed = serde_json::from_str::<Value>(encoded).unwrap_or(Value::Null);
    let Value::Object(map) = parsed else {
        return Value::Object(Map::new());
    };
    let mut details = Map::new();
    for (key, value) in map {
        if !AUDIT_DETAIL_KEYS.contains(&key.as_str()) {
            continue;
        }
        match value {
            Value::Bool(_) | Value::Number(_) | Value::Null => {
                details.insert(key, value);
            }
            Value::String(text) => {
                details.insert(key, Value::String(text.chars().take(120).collect()));
            }
            _ => {}
        }
    }
    Value::Object(details)
}

fn request_rebuild_job(tx: &rusqlite::Transaction<'_>, now: DateTime<Utc>) {
    // Best effort exactly like the Python facade: the entry write already
    // committed and a later explicit rebuild covers a missing request.
    let _ = JobQueue::enqueue_memory_in(
        tx,
        JobType::MemoryRebuild,
        "global",
        SNAPSHOT_ALGORITHM_VERSION,
        0,
        limits::DEFAULT_MAX_ATTEMPTS,
        None,
        now,
    );
}

fn to_json<T: Serialize>(value: &T) -> Result<Value> {
    serde_json::to_value(value)
        .map_err(|_| IwError::internal("memory payload is not JSON-serialisable"))
}

fn insert_field(value: &mut Value, key: &str, field: Value) {
    if let Value::Object(map) = value {
        map.insert(key.to_owned(), field);
    }
}

fn json_map<const N: usize>(pairs: [(&str, Value); N]) -> JsonMap {
    let mut map = Map::new();
    for (key, value) in pairs {
        map.insert(key.to_owned(), value);
    }
    map
}
