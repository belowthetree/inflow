//! Persistent-memory facades on [`IwCore`] and the real Agent memory port.
//!
//! M6 makes persistent memory a first-class part of the core: one
//! [`MemoryService`] is constructed at startup (over the same private database
//! and data directory), every public memory use case delegates to it, and the
//! Agent receives a real [`MemoryReadPort`] backed by that same facade.
//!
//! ## What lives here
//!
//! * public `memory_*` facades over [`MemoryService`]: settings, explicit
//!   behaviour events, overview/composition/completeness/demands, find/read,
//!   status, context, audit, upsert/feedback/confirmation/forget/rebuild;
//! * [`CoreMemoryPort`], the only implementation of the agent's read seam. It
//!   returns the entry/ref/content structure the frozen `memory_find` /
//!   `memory_read` tools expect, plus the demand projection (`demands`) the
//!   retrieval boost reads; it never writes, never sees another audience and
//!   never returns a secret entry;
//! * [`CoreMemoryWritePort`], the agent's write seam: it only creates candidate
//!   agent entries and only applies `confirm`/`pin`, so the model can propose a
//!   memory but never rewrite, reject or unpin what the user stored;
//! * best-effort entry-point capture: after a top-level action succeeds the
//!   core records exactly one explicit event (when learning is enabled),
//!   with a fixed intent and structured item/metadata subject. Event capture
//!   failures are swallowed on purpose: behaviour learning must never change
//!   the outcome of the user action that triggered it.
//!
//! ## Not here
//!
//! Item retrieval, parsing, RAG, Agent history and the desktop/CLI/MCP
//! transports. Memory content is never inserted into the item index, the vector
//! index or the agent transcript; the two read tools are the only path from a
//! model to remembered content.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use inflow_agent::{MemoryReadPort, MemoryWritePort};
use inflow_domain::enums::SecurityLevel;
use inflow_domain::ids::ItemId;
use inflow_domain::models::JsonMap;
use inflow_domain::retrieval::SearchFilters;
use inflow_domain::{ErrorCode, IwError, Locale, Result};
use inflow_memory::contracts::DEFAULT_READ_LIMIT as MEMORY_DEFAULT_READ_LIMIT;
use inflow_memory::{
    subject_filter, EventRequest, MemoryEventType, MemoryFindQuery, MemoryRebuildRequest,
    MemoryService, MemoryUpsertRequest, SessionLabel, SessionPreferenceRequest,
};
use inflow_storage::db::Db;
use inflow_storage::repositories;
use serde_json::{json, Map, Value};

use crate::agent::update_item_use_case;
use crate::core::IwCore;

/// Page size used while walking a cursor for the agent's offset-based port.
const PORT_FIND_PAGE: u32 = 100;
/// Hard cap on the offset a model may page through. The frozen agent tool
/// accepts a larger number, but an unbounded cursor walk would be a local DoS;
/// offsets beyond this cap fail closed instead of silently clamping.
const MAX_PORT_FIND_OFFSET: u32 = 10_000;
/// Maximum length of the one `cursor` value the port reads per page.
const MAX_PORT_CURSOR_CHARS: usize = 64;

/// The agent's read seam over the persistent-memory facade.
///
/// Reads only: `find` pages with the facade's opaque server-side cursor and
/// `read` returns one bounded page of a revision-bound `iwmem1.` reference. The
/// output is the structure the frozen `memory_find`/`memory_read` handlers
/// project (`entries` + `ref`/`count`, `ref`/`content`/`current`/`entry`), so the
/// tools never transcode or fabricate memory data.
pub(crate) struct CoreMemoryPort {
    service: MemoryService,
}

impl CoreMemoryPort {
    /// Build the port over the core's memory facade.
    pub(crate) fn new(service: MemoryService) -> Self {
        Self { service }
    }
}

impl MemoryReadPort for CoreMemoryPort {
    fn find(&self, query: &str, limit: u32, offset: u32) -> Result<Value> {
        if limit == 0 || limit > inflow_agent::MAX_MEMORY_FIND_LIMIT {
            return Err(IwError::validation(
                "limit",
                format!(
                    "limit must be between 1 and {}",
                    inflow_agent::MAX_MEMORY_FIND_LIMIT
                ),
            ));
        }
        if offset > MAX_PORT_FIND_OFFSET {
            return Err(IwError::validation(
                "offset",
                format!("offset must be at most {MAX_PORT_FIND_OFFSET}"),
            )
            .with_detail("max", MAX_PORT_FIND_OFFSET));
        }
        let cleaned = query.trim();
        let text = (!cleaned.is_empty()).then_some(cleaned);
        let mut remaining = offset;
        let mut cursor: Option<String> = None;
        let mut collected: Vec<Value> = Vec::new();
        loop {
            let request = MemoryFindQuery {
                query: text.map(str::to_owned),
                limit: PORT_FIND_PAGE,
                cursor: cursor.clone(),
                ..MemoryFindQuery::default()
            };
            let page = self.service.find(&request)?;
            let entries: Vec<Value> = page
                .get("entries")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter(|item| item.is_object())
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let available = u32::try_from(entries.len()).unwrap_or(u32::MAX);
            if remaining >= available {
                remaining -= available;
            } else {
                for entry in entries.iter().skip(remaining as usize) {
                    collected.push(entry.clone());
                    if collected.len() >= limit as usize {
                        break;
                    }
                }
                remaining = 0;
            }
            if collected.len() >= limit as usize {
                break;
            }
            cursor = page
                .get("cursor")
                .and_then(Value::as_str)
                .filter(|value| value.len() <= MAX_PORT_CURSOR_CHARS)
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        let count = collected.len();
        let mut coverage = Map::new();
        coverage.insert("state".to_owned(), json!("full"));
        coverage.insert("unknown_count".to_owned(), json!(0));
        coverage.insert("stale".to_owned(), json!(false));
        coverage.insert("reasons".to_owned(), json!([]));
        Ok(json!({
            "entries": collected,
            "count": count,
            "limit": limit,
            "offset": offset,
            "cursor": Value::Null,
            "audience": "local",
            "coverage": Value::Object(coverage),
        }))
    }

    fn read(&self, reference: &str) -> Result<Value> {
        self.service
            .read(reference, 0, MEMORY_DEFAULT_READ_LIMIT, "local")
    }

    fn demands(&self, windows: &[u32], limit: u32) -> Result<Value> {
        // Retrieval ranking is a local rendering concern, so the agent-facing
        // seam always reads the `local` audience; the memory facade owns the
        // default 7/30/90 window set when `windows` is empty.
        self.service.demands(windows, limit, "local", None)
    }
}

/// The agent's write seam over the persistent-memory facade.
///
/// Writes only, and only the safe directions: `upsert` creates one `candidate`
/// `preference`/`note` entry with `origin = agent` (it can never correct an
/// existing entry) and `feedback` is limited to `confirm`/`pin`. The model can
/// therefore propose a memory or activate one the user approved, but never
/// reject, unpin or rewrite what the user stored. Both calls act as the `agent`
/// actor, so memory audit rows and revisions record who wrote them.
pub(crate) struct CoreMemoryWritePort {
    service: MemoryService,
}

impl CoreMemoryWritePort {
    /// Build the port over the core's memory facade.
    pub(crate) fn new(service: MemoryService) -> Self {
        Self { service }
    }
}

impl MemoryWritePort for CoreMemoryWritePort {
    fn upsert(
        &self,
        kind: &str,
        title: &str,
        content: &str,
        intent: Option<&str>,
    ) -> Result<Value> {
        agent_upsert_value(&self.service, kind, title, content, intent)
    }

    fn feedback(&self, entry_id: &str, action: &str, expected_revision: u32) -> Result<Value> {
        agent_feedback_value(&self.service, entry_id, action, expected_revision)
    }
}

// ---------------------------------------------------------------------------
// Agent write implementation (shared by the facade and the Agent port)
// ---------------------------------------------------------------------------

/// Create one agent-authored entry: always a candidate, never a correction.
///
/// The subject is never inferred from free text and an existing `entry_id` can
/// never be supplied, so an agent write can only add a new, unconfirmed
/// candidate.
pub(crate) fn agent_upsert_value(
    service: &MemoryService,
    kind: &str,
    title: &str,
    content: &str,
    intent: Option<&str>,
) -> Result<Value> {
    service.upsert_agent(&MemoryUpsertRequest {
        kind: kind.to_owned(),
        title: title.to_owned(),
        content: content.to_owned(),
        intent: intent.map(str::to_owned),
        subject: None,
        entry_id: None,
        expected_revision: None,
        actor: "agent".to_owned(),
    })
}

/// Apply the only two agent feedback actions: `confirm` and `pin`.
///
/// `reject` and `unpin` stay user-only, so the user keeps the final say over what
/// is remembered; any other value is the same stable
/// `memory_invalid_query(field=action)` error.
pub(crate) fn agent_feedback_value(
    service: &MemoryService,
    entry_id: &str,
    action: &str,
    expected_revision: u32,
) -> Result<Value> {
    let action = match action.trim().to_ascii_lowercase().as_str() {
        "confirm" => "confirm",
        "pin" => "pin",
        _ => {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "an agent may only confirm or pin a memory entry",
            )
            .with_detail("field", "action"))
        }
    };
    service.feedback(entry_id, action, expected_revision, "agent")
}

impl IwCore {
    // ------------------------------------------------------------------
    // Public memory facades
    // ------------------------------------------------------------------

    /// The non-sensitive memory settings payload plus `defaults`.
    ///
    /// # Errors
    ///
    /// `storage_error` when the settings row or permission epoch cannot be read.
    pub fn memory_settings(&self) -> Result<Value> {
        self.memory_service().settings()
    }

    /// Atomically merge a partial memory settings update.
    ///
    /// The public surface always acts as the trusted `user`; enabling learning
    /// never backfills history. See [`MemoryService::update_settings`].
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown or invalid setting; storage errors.
    pub fn update_memory_settings(&self, patch: &Value) -> Result<Value> {
        self.memory_service().update_settings(patch, "user")
    }

    /// Record one explicit top-level behaviour event and return its redacted
    /// DTO (`null` while learning is disabled).
    ///
    /// The intent is derived from the event type inside the service; unknown or
    /// secret payloads fail closed and write nothing. A replayed `action_id`
    /// with a different payload is `memory_action_conflict`.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid identifier/type, `memory_action_conflict`
    /// for a conflicting replay, `memory_invalid_query` for a secret payload.
    pub fn memory_record_event(
        &self,
        action_id: &str,
        event_type: &str,
        filters: &[JsonMap],
        query_text: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<Value> {
        let mut request = EventRequest::new(action_id, event_type);
        request.filters = filters.to_vec();
        request.query_text = query_text.map(str::to_owned);
        request.session_id = session_id.map(str::to_owned);
        match self.memory_service().record_event(&request)? {
            Some(event) => serde_json::to_value(event)
                .map_err(|_| IwError::internal("memory event is not JSON-serialisable")),
            None => Ok(Value::Null),
        }
    }

    /// The dashboard overview. `snapshot` never silently becomes `live`.
    ///
    /// `as_of` is an optional RFC3339 instant; a malformed value is a
    /// `validation_error`. Cloud audiences are always denied.
    ///
    /// # Errors
    ///
    /// `validation_error` for a bad read mode/audience/`as_of`,
    /// `memory_cloud_denied` for a cloud audience, plus storage errors.
    pub fn memory_overview(
        &self,
        read_mode: &str,
        audience: &str,
        as_of: Option<&str>,
    ) -> Result<Value> {
        self.memory_service()
            .overview(read_mode, audience, parse_optional_instant(as_of)?)
    }

    /// Real-time composition for one dimension.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown dimension/audience/instant or an
    /// inverted range; `memory_cloud_denied` for a cloud audience.
    pub fn memory_composition(
        &self,
        dimension: &str,
        from_time: Option<&str>,
        to_time: Option<&str>,
        include_deleted: bool,
        audience: &str,
    ) -> Result<Value> {
        self.memory_service().composition(
            dimension,
            parse_optional_instant(from_time)?,
            parse_optional_instant(to_time)?,
            include_deleted,
            audience,
            None,
        )
    }

    /// Processing/availability completeness over the authoritative tables.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown expectation/limit/audience,
    /// `memory_cloud_denied` for a cloud audience, plus storage errors.
    pub fn memory_completeness(
        &self,
        expectation: Option<&str>,
        include_items: bool,
        limit: u32,
        audience: &str,
    ) -> Result<Value> {
        self.memory_service()
            .completeness(expectation, include_items, limit, audience, None)
    }

    /// The 7/30/90-day demand projection list.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unsupported window/limit/audience,
    /// `memory_cloud_denied` for a cloud audience.
    pub fn memory_demands(&self, windows: &[u32], limit: u32, audience: &str) -> Result<Value> {
        self.memory_service()
            .demands(windows, limit, audience, None)
    }

    /// Propose bounded candidate preferences from a session's cited entry labels.
    ///
    /// Reads every cited item in one batch (skipping missing, soft-deleted and
    /// `secret` items), groups the authoritative `category` and each `tag` into
    /// one label per distinct label, and forwards at most three labels with at
    /// least two cited entries to the memory facade. The payload is
    /// `{created, refreshed, skipped_reason}`: `created`/`refreshed` are entry
    /// ids, and `skipped_reason` is `disabled` or `insufficient_turns` when the
    /// opt-in gate is off or the session is too short. Nothing derived here ever
    /// contains query text, answer text or item content; the memory layer builds
    /// a deterministic template and candidate entries stay out of context until
    /// the user confirms them. The caller treats failures as best effort.
    ///
    /// # Errors
    ///
    /// `storage_error` when the item batch or the single memory transaction
    /// fails; `validation_error` for a malformed `session_id` reaching the
    /// evidence link.
    pub fn memory_propose_session_preferences(
        &self,
        session_id: &str,
        cited_item_ids: &[String],
        turns: u32,
    ) -> Result<Value> {
        propose_session_preferences(
            self.memory_service(),
            self.db(),
            session_id,
            cited_item_ids,
            turns,
            self.runtime_locale(),
        )
    }

    /// Structured, literal, keyset-paged entry search.
    ///
    /// `params` is the Python method's JSON object: `kind`, `status`, `origin`,
    /// `intent`, `query`, `subject`, `pinned`, `derived`, `limit`, `cursor`,
    /// `audience`. Unknown keys are rejected before any read; the default limit
    /// is 20 and 100 is the maximum.
    ///
    /// # Errors
    ///
    /// `validation_error` for malformed/unknown parameters,
    /// `memory_cloud_denied` for a cloud audience, `memory_scope_changed` or
    /// `memory_cursor_expired` for a stale cursor.
    pub fn memory_find(&self, params: &Value) -> Result<Value> {
        let map = object_params(params)?;
        reject_unknown(
            map,
            &[
                "kind", "status", "origin", "intent", "query", "subject", "pinned", "derived",
                "limit", "cursor", "audience",
            ],
        )?;
        let mut request = MemoryFindQuery {
            kind: optional_string(map, "kind")?,
            status: optional_string(map, "status")?,
            origin: optional_string(map, "origin")?,
            intent: optional_string(map, "intent")?,
            query: optional_string(map, "query")?,
            pinned: optional_bool(map, "pinned")?,
            derived: optional_bool(map, "derived")?,
            cursor: optional_string(map, "cursor")?,
            audience: optional_string(map, "audience")?.unwrap_or_else(|| "local".to_owned()),
            ..MemoryFindQuery::default()
        };
        if let Some(limit) = optional_u32(map, "limit")? {
            request.limit = limit;
        }
        request.subject = subject_params(map)?;
        self.memory_service().find(&request)
    }

    /// Read one bounded page of an `iwmem1.` reference.
    ///
    /// # Errors
    ///
    /// `memory_invalid_ref` for a malformed reference, `memory_source_changed`
    /// for a ref whose stored revision no longer matches, `memory_not_found` for
    /// a forgotten entry, `memory_cloud_denied` for a cloud audience.
    pub fn memory_read(
        &self,
        reference: &str,
        offset: u32,
        limit: u32,
        audience: &str,
    ) -> Result<Value> {
        self.memory_service()
            .read(reference, offset, limit, audience)
    }

    /// The complete redacted diagnostic status payload.
    ///
    /// # Errors
    ///
    /// `storage_error` when a memory table cannot be read.
    pub fn memory_status(&self) -> Result<Value> {
        self.memory_service().status()
    }

    /// The bounded automatic Agent context (explicit intent/filters only).
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown intent/audience/budget,
    /// `memory_cloud_denied` for a cloud audience, plus storage errors.
    pub fn memory_context(
        &self,
        intent: Option<&str>,
        subject: Option<&[JsonMap]>,
        audience: &str,
        max_entries: Option<u32>,
        max_chars: Option<u32>,
    ) -> Result<Value> {
        self.memory_service().context(
            None,
            intent,
            subject.unwrap_or(&[]),
            audience,
            max_entries,
            max_chars,
        )
    }

    /// Recent redacted memory audit rows (newest first).
    ///
    /// # Errors
    ///
    /// `validation_error` for a limit outside 1–500; storage errors.
    pub fn memory_audit(&self, limit: u32, operation: Option<&str>) -> Result<Value> {
        self.memory_service().audit(limit, operation)
    }

    /// Create a trusted user memory entry, or correct one with optimistic
    /// concurrency. `kind`/`title`/`content` are required; a correction also
    /// requires `expected_revision`.
    ///
    /// # Errors
    ///
    /// `validation_error`/`memory_invalid_query` for invalid input,
    /// `memory_revision_conflict` for a stale correction,
    /// `memory_suppressed` after a forget, plus storage errors.
    pub fn memory_upsert(
        &self,
        kind: &str,
        title: &str,
        content: &str,
        intent: Option<&str>,
        subject: Option<&[JsonMap]>,
        entry_id: Option<&str>,
        expected_revision: Option<u32>,
    ) -> Result<Value> {
        self.memory_service().upsert(&MemoryUpsertRequest {
            kind: kind.to_owned(),
            title: title.to_owned(),
            content: content.to_owned(),
            intent: intent.map(str::to_owned),
            subject: subject.map(<[JsonMap]>::to_vec),
            entry_id: entry_id.map(str::to_owned),
            expected_revision,
            actor: "user".to_owned(),
        })
    }

    /// Apply trusted `confirm` / `reject` / `pin` / `unpin`.
    ///
    /// # Errors
    ///
    /// `memory_revision_conflict` for a stale revision, `memory_not_found` for an
    /// unknown entry, `validation_error` for an unknown action, plus storage
    /// errors.
    pub fn memory_feedback(
        &self,
        entry_id: &str,
        action: &str,
        expected_revision: u32,
    ) -> Result<Value> {
        self.memory_service()
            .feedback(entry_id, action, expected_revision, "user")
    }

    /// Create one agent-authored memory entry as the trusted `agent` actor.
    ///
    /// The entry is always a `candidate` `preference`/`note` with `origin =
    /// agent`, `normal` / `local_only` and `is_derived = false`; it stays out of
    /// every context and retrieval surface until a user `confirm`. This facade
    /// only creates — there is no agent correction path.
    ///
    /// # Errors
    ///
    /// `memory_invalid_query` for a demand/unknown kind or an invalid intent,
    /// `validation_error` for an empty/oversized title or content,
    /// `memory_suppressed` after a forget, plus storage errors.
    pub fn memory_agent_upsert(
        &self,
        kind: &str,
        title: &str,
        content: &str,
        intent: Option<&str>,
    ) -> Result<Value> {
        agent_upsert_value(self.memory_service(), kind, title, content, intent)
    }

    /// Apply one agent feedback action: `confirm` or `pin` only.
    ///
    /// An agent may never `reject` or `unpin` a memory entry.
    ///
    /// # Errors
    ///
    /// `memory_invalid_query` (`field=action`) for `reject`/`unpin` or any other
    /// value, `memory_revision_conflict` for a stale revision, `memory_not_found`
    /// for an unknown entry, plus storage errors.
    pub fn memory_agent_feedback(
        &self,
        entry_id: &str,
        action: &str,
        expected_revision: u32,
    ) -> Result<Value> {
        agent_feedback_value(self.memory_service(), entry_id, action, expected_revision)
    }

    /// Issue one target-bound one-time confirmation token.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown operation or missing target,
    /// `memory_not_found` for an unknown entry/suppression,
    /// `memory_cloud_denied` for a cloud audience.
    pub fn memory_request_confirmation(
        &self,
        operation: &str,
        target_id: Option<&str>,
        expected_revision: Option<u32>,
        audience: &str,
    ) -> Result<Value> {
        self.memory_service().request_confirmation(
            operation,
            target_id,
            expected_revision,
            audience,
        )
    }

    /// Forget one entry after consuming its one-time token.
    ///
    /// # Errors
    ///
    /// `memory_confirmation_required` for a missing/consumed token,
    /// `memory_revision_conflict` for a stale revision, plus storage errors.
    pub fn memory_forget(
        &self,
        entry_id: &str,
        expected_revision: u32,
        confirmation_token: &str,
    ) -> Result<Value> {
        self.memory_service().forget(
            entry_id,
            expected_revision,
            confirmation_token,
            "user",
            "local",
        )
    }

    /// Delete every retained behaviour event and every demand derived from
    /// them, after consuming a one-time `memory_clear_behavior_history` token.
    ///
    /// User-authored entries are kept and no suppression is written; ready
    /// snapshots, paging cursors and the demand checkpoint are invalidated so
    /// the next read starts from the empty event history. This facade never
    /// records a behaviour event itself.
    ///
    /// # Errors
    ///
    /// `validation_error` for an empty token; `memory_confirmation_required`
    /// for an unknown, expired or already-used token; storage errors.
    pub fn memory_clear_behavior_history(&self, confirmation_token: &str) -> Result<Value> {
        self.memory_service()
            .clear_behavior_history(confirmation_token)
    }

    /// Rebuild the derived projections and publish one overview snapshot.
    ///
    /// # Errors
    ///
    /// `memory_invalid_query` for an unknown mode or missing suppression
    /// target/token; `memory_confirmation_required` for a bad token; storage and
    /// snapshot errors.
    pub fn memory_rebuild(
        &self,
        mode: &str,
        include_forgotten: bool,
        suppression_id: Option<&str>,
        confirmation_token: Option<&str>,
    ) -> Result<Value> {
        self.memory_service().rebuild(&MemoryRebuildRequest {
            mode: mode.to_owned(),
            include_forgotten,
            suppression_id: suppression_id.map(str::to_owned),
            confirmation_token: confirmation_token.map(str::to_owned),
            actor: "system".to_owned(),
        })
    }

    // ------------------------------------------------------------------
    // Entry-point behaviour capture (best effort)
    // ------------------------------------------------------------------

    /// Record one `capture` action for a newly stored item, if enabled.
    pub(crate) fn record_capture_event(&self, item_id: &str) {
        self.record_event_best_effort(
            MemoryEventType::Capture,
            vec![subject_filter("item", item_id)],
            None,
            None,
            None,
        );
    }

    /// Record one `search` action for a top-level search, if enabled.
    pub(crate) fn record_search_event(&self, query: &str, filters: &SearchFilters) {
        self.record_event_best_effort(
            MemoryEventType::Search,
            search_subject(filters),
            Some(query),
            None,
            None,
        );
    }

    /// Record the one `ask` action of a top-level answer request.
    pub(crate) fn record_ask_event(
        &self,
        query: &str,
        filters: &SearchFilters,
        session_id: Option<&str>,
    ) {
        self.record_event_best_effort(
            MemoryEventType::Ask,
            search_subject(filters),
            Some(query),
            session_id,
            None,
        );
    }

    /// Record one `open` action; opening never promotes a demand.
    pub(crate) fn record_open_event(&self, item_id: &str) {
        self.record_event_best_effort(
            MemoryEventType::Open,
            vec![subject_filter("item", item_id)],
            None,
            None,
            Some(false),
        );
    }

    /// Record one `update` action for a top-level metadata update.
    pub(crate) fn record_update_event(&self, item_id: &str) {
        self.record_event_best_effort(
            MemoryEventType::Update,
            vec![subject_filter("item", item_id)],
            None,
            None,
            None,
        );
    }

    fn record_event_best_effort(
        &self,
        event: MemoryEventType,
        filters: Vec<JsonMap>,
        query_text: Option<&str>,
        session_id: Option<&str>,
        promotion_eligible: Option<bool>,
    ) {
        let mut request = EventRequest::new(next_action_id(), event.as_str());
        request.filters = filters;
        request.query_text = query_text.map(str::to_owned);
        request.session_id = session_id.map(str::to_owned);
        request.promotion_eligible = promotion_eligible;
        // Behaviour capture is strictly best effort: a disabled store, a closed
        // database or an action-id conflict must never fail the user action.
        let _ = self.memory_service().record_event(&request);
    }

    // ------------------------------------------------------------------
    // Metadata update entry point
    // ------------------------------------------------------------------

    /// Update whitelisted item metadata with optimistic concurrency.
    ///
    /// This promotes the use case the Agent's write tool already uses to the
    /// public core surface, so an explicit user update is one top-level entry
    /// point and records exactly one `update` behaviour event (never the agent's
    /// internal tool calls). The returned payload is the aggregated item detail.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid item id or patch,
    /// `item_not_found` for a missing/soft-deleted item,
    /// `revision_conflict` for a stale `expected_revision`, plus storage errors.
    pub fn update_item(
        &self,
        item_id: &str,
        expected_revision: u32,
        patch: &JsonMap,
    ) -> Result<Value> {
        let updated =
            update_item_use_case(self.db(), self.chunker(), item_id, expected_revision, patch)?;
        self.notify_worker();
        if let Some(id) = updated.get("id").and_then(Value::as_str) {
            self.record_update_event(id);
        }
        Ok(updated)
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn next_action_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let stamp = inflow_domain::validate::utc_now().timestamp_micros();
    format!("core-{stamp}-{counter}")
}

fn search_subject(filters: &SearchFilters) -> Vec<JsonMap> {
    let mut subject: Vec<JsonMap> = Vec::new();
    if let Some(item_type) = filters.item_type() {
        subject.push(subject_filter("primary_type", item_type.as_str()));
    }
    if let Some(category) = filters.category() {
        subject.push(subject_filter("category", category));
    }
    for tag in filters.tags() {
        subject.push(subject_filter("tag", tag));
    }
    subject
}

fn parse_optional_instant(value: Option<&str>) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
    value.map(inflow_memory::parse_utc_micros).transpose()
}

fn object_params(params: &Value) -> Result<&Map<String, Value>> {
    match params {
        Value::Object(map) => Ok(map),
        _ => Err(IwError::validation("params", "params must be an object")),
    }
}

fn reject_unknown(map: &Map<String, Value>, allowed: &[&str]) -> Result<()> {
    if let Some(key) = map.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(IwError::validation("params", "unknown memory parameter")
            .with_detail("unknown", key.as_str()));
    }
    Ok(())
}

fn optional_string(map: &Map<String, Value>, key: &str) -> Result<Option<String>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(IwError::validation(key, format!("{key} must be text"))),
    }
}

fn optional_bool(map: &Map<String, Value>, key: &str) -> Result<Option<bool>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(IwError::validation(key, format!("{key} must be a boolean"))),
    }
}

fn optional_u32(map: &Map<String, Value>, key: &str) -> Result<Option<u32>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let Some(number) = value.as_u64() else {
                return Err(IwError::validation(
                    key,
                    format!("{key} must be a non-negative integer"),
                ));
            };
            u32::try_from(number).map(Some).map_err(|_| {
                IwError::validation(key, format!("{key} must be a non-negative integer"))
            })
        }
    }
}

fn subject_params(map: &Map<String, Value>) -> Result<Vec<JsonMap>> {
    let Some(value) = map.get("subject") else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Value::Array(items) = value else {
        return Err(IwError::validation(
            "subject",
            "subject must be a list of filters",
        ));
    };
    let mut subject = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Value::Object(filter) = item else {
            return Err(IwError::validation(
                format!("subject[{index}]"),
                "subject filters must be objects",
            ));
        };
        subject.push(filter.clone());
    }
    Ok(subject)
}

// ---------------------------------------------------------------------------
// Session-end candidate preferences (T5.3b)
// ---------------------------------------------------------------------------

/// Maximum labels one proposal forwards (the memory layer clamps to three).
const SESSION_PREFERENCE_MAX_CANDIDATES: u32 = 3;

/// Aggregate citations into labels and propose candidate preferences.
///
/// Shared by [`IwCore::memory_propose_session_preferences`] and the streaming
/// completion hook, which has no `&IwCore` back-reference.
pub(crate) fn propose_session_preferences(
    memory: &MemoryService,
    db: &Db,
    session_id: &str,
    cited_item_ids: &[String],
    turns: u32,
    locale: Locale,
) -> Result<Value> {
    let mut ids: Vec<ItemId> = Vec::with_capacity(cited_item_ids.len());
    let mut seen: HashSet<ItemId> = HashSet::with_capacity(cited_item_ids.len());
    for raw in cited_item_ids {
        let Ok(item_id) = ItemId::parse(raw.trim(), "item_id") else {
            // A citation must never fail the proposal; malformed ids are skipped.
            continue;
        };
        if seen.insert(item_id) {
            ids.push(item_id);
        }
    }
    let mut labels: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    if !ids.is_empty() {
        let details = db.read(|connection| repositories::item_details(connection, &ids, false))?;
        for detail in details {
            let item = detail.item();
            if item.deleted_at().is_some() || item.security_level() == SecurityLevel::Secret {
                continue;
            }
            let item_id = item.id().to_string();
            if let Some(category) = item
                .category()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                labels
                    .entry(("category".to_owned(), category.to_owned()))
                    .or_default()
                    .insert(item_id.clone());
            }
            for tag in item.tags() {
                let tag = tag.trim();
                if tag.is_empty() {
                    continue;
                }
                labels
                    .entry(("tag".to_owned(), tag.to_owned()))
                    .or_default()
                    .insert(item_id.clone());
            }
        }
    }
    let labels: Vec<SessionLabel> = labels
        .into_iter()
        .map(|((subject_type, value), item_ids)| SessionLabel {
            subject_type,
            value,
            item_ids: item_ids.into_iter().collect(),
        })
        .collect();
    let request = SessionPreferenceRequest {
        session_id: session_id.to_owned(),
        turns,
        labels,
        max_candidates: SESSION_PREFERENCE_MAX_CANDIDATES,
    };
    let outcome = memory.propose_session_preferences_for_locale(&request, locale)?;
    Ok(json!({
        "created": outcome.created,
        "refreshed": outcome.refreshed,
        "skipped_reason": outcome.skipped_reason,
    }))
}

/// The number of user turns persisted for one session (0 when never written).
///
/// Read failures degrade to zero: a proposal is best effort and must never make
/// an agent call fail.
pub(crate) fn persisted_user_turns(db: &Db, session_id: &str) -> u32 {
    let count = db.read(|connection| {
        connection
            .query_row(
                "SELECT COUNT(*) FROM agent_messages WHERE session_id = ?1 AND role = 'user'",
                [session_id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| {
                IwError::storage(format!("failed to count persisted user turns: {error}"))
            })
    });
    match count {
        Ok(total) => u32::try_from(total).unwrap_or(u32::MAX),
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{DateTime, TimeZone, Utc};
    use serde_json::json;

    use inflow_domain::ErrorCode;
    use inflow_memory::{MemoryService, MemoryUpsertRequest};
    use inflow_storage::db::Db;
    use inflow_testkit::TempDataDir;

    use super::*;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0)
            .single()
            .expect("valid timestamp")
    }

    fn fixture() -> (TempDataDir, CoreMemoryPort) {
        let dir = TempDataDir::new();
        let db = Arc::new(Db::open(dir.join("infoworld.db")).expect("open database"));
        let service = MemoryService::new(Arc::clone(&db), dir.path())
            .expect("memory service")
            .with_clock(Arc::new(now));
        for title in ["Alpha memory", "Alpha second"] {
            service
                .upsert(&MemoryUpsertRequest {
                    kind: "note".to_owned(),
                    title: title.to_owned(),
                    content: format!("{title} body"),
                    ..MemoryUpsertRequest::default()
                })
                .expect("create entry");
        }
        (dir, CoreMemoryPort::new(service))
    }

    #[test]
    fn port_finds_and_reads_what_the_tui_tools_project() {
        let (_dir, port) = fixture();
        let page = port.find("Alpha", 10, 0).expect("find");
        assert_eq!(page["count"], 2);
        let entries = page["entries"].as_array().expect("entries");
        assert!(entries.iter().all(|entry| entry["ref"]
            .as_str()
            .is_some_and(|value| value.starts_with("iwmem1."))));
        let reference = entries[0]["ref"].as_str().expect("ref");
        let read = port.read(reference).expect("read");
        assert_eq!(read["current"], true);
        assert!(read["content"]
            .as_str()
            .is_some_and(|content| content.ends_with(" body")));
        let summary = read["entry"].as_object().expect("entry summary");
        assert!(summary.get("entry_id").is_some());
        assert!(summary.get("content").is_none());

        // Offset paging walks the facade's opaque cursor and returns one page.
        let first = port.find("Alpha", 1, 0).expect("first page");
        let second = port.find("Alpha", 1, 1).expect("second page");
        assert_eq!(first["count"], 1);
        assert_eq!(second["count"], 1);
        assert_ne!(
            first["entries"][0]["entry_id"],
            second["entries"][0]["entry_id"]
        );
        let beyond = port.find("Alpha", 1, 2).expect("past the end");
        assert_eq!(beyond["count"], 0);
        assert_eq!(beyond["entries"], json!([]));
    }

    #[test]
    fn port_rejects_unsafe_budgets() {
        let (_dir, port) = fixture();
        assert_eq!(
            port.find("Alpha", 0, 0).expect_err("zero limit").code(),
            ErrorCode::ValidationError
        );
        assert_eq!(
            port.find("Alpha", 10, MAX_PORT_FIND_OFFSET + 1)
                .expect_err("huge offset")
                .code(),
            ErrorCode::ValidationError
        );
        let bad_ref = port.read("not-a-ref").expect_err("invalid ref");
        assert_eq!(bad_ref.code(), ErrorCode::MemoryInvalidRef);
    }

    #[test]
    fn port_reads_the_local_demand_projection_for_the_retrieval_boost() {
        let (_dir, port) = fixture();
        // No demand entries have been projected: the payload is the empty list
        // with the memory layer's default 7/30/90 windows.
        let demands = port.demands(&[], 5).expect("demands");
        assert_eq!(demands["windows"], json!([7, 30, 90]));
        assert_eq!(demands["demands"], json!([]));
        assert_eq!(demands["count"], 0);
        // An explicit window list is forwarded as-is.
        let custom = port.demands(&[7], 2).expect("custom windows");
        assert_eq!(custom["windows"], json!([7]));
        // The fake-free port never exposes entry bodies through this read.
        assert!(demands.get("content").is_none());
        assert!(demands.get("title").is_none());
    }
}
