//! Agent composition and streaming use cases over `iw-agent`.
//!
//! `iw-agent` owns the frozen contracts, the policy-gated tool registry, the
//! bounded model loop, the in-memory run registry and the persisted transcript.
//! This module is the `iw-core` side of that crate:
//!
//! * [`CoreInfoPort`] implements the agent's `InfoPort` over the private
//!   database and RAG use cases, so tools never touch a repository, file or
//!   network directly;
//! * [`AgentRuntime`] builds the real [`AgentService`] with the configured chat
//!   provider (persisted RAG settings + the independent `SecretFile` slot) and
//!   owns one `AgentRunRegistry`, an `AgentAuditStore` and the run payloads that
//!   the frozen `AgentRunResult` deliberately does not carry;
//! * [`IwCore`] exposes stable JSON facades (`agent_ask`, `agent_start`,
//!   `agent_events`, `agent_cancel`, `agent_audit`, session history and the
//!   shutdown seam) shaped exactly like the Python service payloads.
//!
//! ## Dependency and permission invariants
//!
//! The dependency direction is `iw-agent <- iw-core`: the agent crate never
//! references this module. The default composition is read-only
//! (`AgentService` built with `allow_writes = false`), matching the Python
//! production service: write tools are not registered unless the caller
//! *explicitly* confirms one of them. When it does, the write-enabled service
//! is built for that call only and the high-risk update still needs an explicit
//! confirmation in `confirmed_tools`; every attempt (success, error, denial,
//! needs-confirmation) is audited by the registry.
//!
//! ## History and streaming
//!
//! `agent_ask` never writes history. `agent_start` validates synchronously,
//! persists the user turn (one transaction), then starts a background worker on
//! the run registry. The worker appends `text`/`tool` events in order, writes
//! the terminal agent turn best effort *before* publishing the result, and only
//! then calls `registry.finish`, so a caller that observes `done == true` can
//! immediately read the transcript. History lives in `agent_sessions` /
//! `agent_messages` and is never inserted into the normal item index, vector
//! index or model context.
//!
//! The run page's wire `result` carries `mode` and `citations` (plus the frozen
//! `AgentRunResult` fields). Those two fields are kept in this facade; the
//! registry contract and `AgentRunResult` are not modified.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, SecondsFormat, Utc};
use iw_agent::contracts::MAX_AUDIT_PAGE_LIMIT;
use iw_agent::{
    finish_streaming_history, get_session, list_sessions_page, new_run_id, normalize_session_id,
    start_streaming_history, AgentAuditStore, AgentEvent, AgentMode, AgentRunRegistry,
    AgentRunResult, AgentService, AgentServiceOptions, AgentTurn, InfoPort, MemoryReadPort, Risk,
    RunStatus, ToolCallRecord,
};
use iw_domain::enums::{ActorKind, CloudPolicy, JobType};
use iw_domain::ids::{AgentRunId, DocumentId, ItemId, JobId, RevisionId};
use iw_domain::limits;
use iw_domain::models::{Document, Item, JsonMap, Revision};
use iw_domain::retrieval::SearchFilters;
use iw_domain::validate::utc_now;
use iw_domain::{IwError, Result};
use iw_jobs::models::Job;
use iw_jobs::queue::JobQueue;
use iw_memory::MemoryService;
use iw_parsing::TextChunker;
use iw_rag::{AnswerMode, ChatProvider, SearchMode};
use iw_storage::db::Db;
use iw_storage::index;
use iw_storage::repositories;
use iw_storage::secrets::SecretFile;
use serde_json::{json, Value};

use crate::core::{capture_text_use_case, item_detail_json, IwCore};
use crate::dto::CaptureTextInput;
use crate::memory::CoreMemoryPort;
use crate::wire::{
    to_value, AgentCancelWire, AgentEventWire, AgentResultWire, AgentRunPageWire,
    AgentRunStartedWire, AgentSessionDetailWire, AgentSessionListWire,
};

/// Longest summary accepted by the item-update use case (matches Python).
const MAX_SUMMARY_CHARS: usize = 4_000;

/// Tool names that grant the write mode for one agent call. A read-only tool in
/// `confirmed_tools` never enables writes.
const WRITE_TOOLS: [&str; 2] = ["info_capture", "info_update"];

// ----------------------------------------------------------------------
// InfoPort adapter
// ----------------------------------------------------------------------

/// The agent's `InfoPort` over `iw-core`'s private database and RAG use cases.
///
/// Every method delegates to the same implementation the public `IwCore` use
/// cases use (`crate::rag` / `crate::core`), so the agent never re-implements
/// retrieval, capture or update semantics. The persistent-memory read seam is a
/// separate [`CoreMemoryPort`](crate::memory::CoreMemoryPort) over the same
/// [`MemoryService`]; it is never faked and never mixed into item retrieval.
pub(crate) struct CoreInfoPort {
    db: Arc<Db>,
    chunker: TextChunker,
    secrets: Arc<SecretFile>,
}

impl CoreInfoPort {
    fn item_detail(&self, raw_id: &str) -> Result<Value> {
        let item_id = ItemId::parse(raw_id, "item_id")?;
        let detail = self
            .db
            .snapshot(|connection| repositories::item_detail(connection, item_id, false))?;
        let Some(detail) = detail else {
            return Err(IwError::item_not_found(item_id));
        };
        Ok(item_detail_json(&detail))
    }
}

impl InfoPort for CoreInfoPort {
    fn search_hybrid(
        &self,
        query: &str,
        limit: u32,
        mode: SearchMode,
        filters: &SearchFilters,
    ) -> Result<Value> {
        crate::rag::search_hybrid_value(&self.db, query, limit, mode, filters)
    }

    fn ask(
        &self,
        question: &str,
        limit: u32,
        mode: AnswerMode,
        filters: &SearchFilters,
    ) -> Result<Value> {
        crate::rag::ask_value(&self.db, &self.secrets, question, limit, mode, filters)
    }

    fn get_item(&self, item_id: &str) -> Result<Value> {
        self.item_detail(item_id)
    }

    fn job_status(&self, job_id: &str) -> Result<Value> {
        let job_id = JobId::parse(job_id, "job_id")?;
        let job = JobQueue::new(Arc::clone(&self.db)).get(job_id)?;
        Ok(job_json(&job))
    }

    fn capture_text(&self, text: &str, title: Option<&str>) -> Result<Value> {
        let captured = capture_text_use_case(
            &self.db,
            &self.chunker,
            CaptureTextInput {
                text: text.to_owned(),
                title: title.map(str::to_owned),
                security_level: None,
                item_type: None,
                source_app: None,
                metadata: None,
                cloud_policy: None,
            },
        )?;
        self.item_detail(&captured.item.id)
    }

    fn update_item(&self, item_id: &str, expected_revision: u32, patch: &JsonMap) -> Result<Value> {
        update_item_use_case(&self.db, &self.chunker, item_id, expected_revision, patch)
    }
}

// ----------------------------------------------------------------------
// Run payload table
// ----------------------------------------------------------------------

/// Facade-side result of one run. The registry stores the frozen
/// [`AgentRunResult`]; this enum keeps the extra wire fields (`mode`,
/// `citations`) and the exact Python payload shape without widening that struct.
#[derive(Debug, Clone)]
enum RunPayload {
    /// The run is registered but has not published its result yet. The mode is
    /// the resolved request mode, used only if a worker panics before it can
    /// store its final payload.
    Pending(AgentMode),
    /// The final typed wire produced by [`AgentResultWire::from_payload`].
    Final(AgentResultWire),
}

// ----------------------------------------------------------------------
// Runtime
// ----------------------------------------------------------------------

/// Composition root for the agent use cases over one open core.
///
/// The runtime holds no back-reference to [`IwCore`], so it can never create an
/// `Arc` cycle; it owns the private database handle, the credential file, the
/// tool port, the audit store and one run registry. It is cheap to construct
/// (no I/O beyond the already-open database) and is created once per core.
pub(crate) struct AgentRuntime {
    db: Arc<Db>,
    secrets: Arc<SecretFile>,
    port: Arc<CoreInfoPort>,
    memory: Arc<dyn MemoryReadPort>,
    audit: AgentAuditStore,
    registry: Arc<AgentRunRegistry>,
    payloads: Arc<Mutex<HashMap<AgentRunId, RunPayload>>>,
    /// Test seam only: when set, every service build uses this provider instead
    /// of the persisted active provider. Production construction leaves it
    /// `None`, so the real RAG settings/SecretFile path is always exercised.
    provider: Option<Arc<dyn ChatProvider>>,
}

impl AgentRuntime {
    /// Build the production runtime (provider resolved from RAG settings).
    pub(crate) fn new(
        db: Arc<Db>,
        chunker: TextChunker,
        secrets: Arc<SecretFile>,
        memory: MemoryService,
    ) -> Self {
        Self::build(db, chunker, secrets, memory, None)
    }

    /// Build a runtime with an explicit chat provider for tests.
    #[cfg(test)]
    pub(crate) fn with_provider(
        db: Arc<Db>,
        chunker: TextChunker,
        secrets: Arc<SecretFile>,
        memory: MemoryService,
        provider: Arc<dyn ChatProvider>,
    ) -> Self {
        Self::build(db, chunker, secrets, memory, Some(provider))
    }

    fn build(
        db: Arc<Db>,
        chunker: TextChunker,
        secrets: Arc<SecretFile>,
        memory: MemoryService,
        provider: Option<Arc<dyn ChatProvider>>,
    ) -> Self {
        let port = Arc::new(CoreInfoPort {
            db: Arc::clone(&db),
            chunker,
            secrets: Arc::clone(&secrets),
        });
        let memory: Arc<dyn MemoryReadPort> = Arc::new(CoreMemoryPort::new(memory));
        let audit = AgentAuditStore::new(Arc::clone(&db));
        Self {
            db,
            secrets,
            port,
            memory,
            audit,
            registry: Arc::new(AgentRunRegistry::new()),
            payloads: Arc::new(Mutex::new(HashMap::new())),
            provider,
        }
    }

    fn payloads(&self) -> MutexGuard<'_, HashMap<AgentRunId, RunPayload>> {
        self.payloads
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn provider(&self) -> Result<Option<Arc<dyn ChatProvider>>> {
        if let Some(provider) = &self.provider {
            return Ok(Some(Arc::clone(provider)));
        }
        crate::rag::chat_provider_for_agent(&self.db, &self.secrets)
    }

    fn service(&self, allow_writes: bool) -> Result<AgentService> {
        let provider = self.provider()?;
        let info: Arc<dyn InfoPort> = self.port.clone();
        // A real persistent-memory read port is always supplied, so the two
        // memory tools are registered (scope-gated by `memory:read`) and never
        // fabricated. The default policy stays read-only.
        AgentService::new(
            info,
            Some(Arc::clone(&self.memory)),
            provider,
            self.audit.clone(),
            allow_writes,
        )
    }

    /// Drop facade payloads whose run the registry no longer retains. Keeps the
    /// overlay table bounded by the registry's own retention/eviction rules.
    fn prune_payloads(&self) {
        let ids: Vec<AgentRunId> = self.payloads().keys().copied().collect();
        let stale: Vec<AgentRunId> = ids
            .into_iter()
            .filter(|run_id| self.registry.read(*run_id, u64::MAX).is_err())
            .collect();
        if stale.is_empty() {
            return;
        }
        let mut payloads = self.payloads();
        for run_id in stale {
            payloads.remove(&run_id);
        }
    }

    // ------------------------------------------------------------------
    // Non-streaming question
    // ------------------------------------------------------------------

    pub(crate) fn ask(
        &self,
        question: &str,
        session_id: Option<&str>,
        mode: AgentMode,
        limit: u32,
        confirmed_tools: &BTreeSet<String>,
    ) -> Result<AgentResultWire> {
        let session = match session_id {
            Some(value) => value.trim().to_owned(),
            None => generated_session_id(),
        };
        let allow_writes = write_mode_requested(confirmed_tools);
        let service = self.service(allow_writes)?;
        let payload = service.run_with_options(
            question,
            &session,
            AgentServiceOptions {
                mode,
                limit,
                confirmed_tools: confirmed_tools.clone(),
                on_event: None,
                cancel: None,
            },
        )?;
        AgentResultWire::from_payload(&payload, mode, &session)
    }

    // ------------------------------------------------------------------
    // Streaming run
    // ------------------------------------------------------------------

    pub(crate) fn start(
        &self,
        question: &str,
        session_id: Option<&str>,
        mode: AgentMode,
        limit: u32,
    ) -> Result<AgentRunStartedWire> {
        if self.registry.is_closed() {
            return Err(IwError::service_closed());
        }
        let session = match session_id {
            Some(value) => normalize_session_id(value)?,
            None => generated_session_id(),
        };
        // Validate exactly like `agent_ask` before anything is written.
        let (question, _session, limit) =
            AgentService::validate_request(question, &session, limit)?;
        // Build the read-only service synchronously so a broken provider
        // configuration fails the start instead of being reported later.
        let service = Arc::new(self.service(false)?);
        let run_id = new_run_id();
        self.prune_payloads();
        self.payloads().insert(run_id, RunPayload::Pending(mode));

        // The user turn is persisted before the worker exists. A failure here
        // returns to the caller (and the transaction left no session behind).
        if let Err(error) = start_streaming_history(&self.db, &session, &question, utc_now()) {
            self.payloads().remove(&run_id);
            return Err(error);
        }

        let registry = Arc::clone(&self.registry);
        let payloads = Arc::clone(&self.payloads);
        let db = Arc::clone(&self.db);
        let worker_session = session.clone();
        let worker_question = question.clone();
        let started = self
            .registry
            .start_worker(run_id, &session, move |started_run_id| {
                let event_registry = Arc::clone(&registry);
                let mut on_event = move |event: &AgentEvent| {
                    let _ =
                        event_registry.append_events(started_run_id, std::slice::from_ref(event));
                };
                let cancel_registry = Arc::clone(&registry);
                let cancel = move || cancel_registry.cancel_requested(started_run_id);
                let payload = match service.run_with_options(
                    &worker_question,
                    &worker_session,
                    AgentServiceOptions {
                        mode,
                        limit,
                        confirmed_tools: BTreeSet::new(),
                        on_event: Some(&mut on_event),
                        cancel: Some(&cancel),
                    },
                ) {
                    Ok(value) => value,
                    // Structured and unexpected errors are both reported as the
                    // stable `llm_unavailable` payload; no error text can leak into
                    // history or the run result.
                    Err(_) => failure_payload(&worker_session, mode),
                };

                // Completion history is best effort and happens *before* the run
                // result is published, so `done == true` implies a readable turn.
                let citations = payload_citations(&payload);
                let turn = AgentTurn {
                    content: payload
                        .get("answer")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    status: payload.get("status").and_then(Value::as_str),
                    mode: payload.get("mode").and_then(Value::as_str),
                    steps: payload
                        .get("steps")
                        .and_then(Value::as_u64)
                        .and_then(|value| u32::try_from(value).ok()),
                    citations: &citations,
                };
                let _ = finish_streaming_history(&db, &worker_session, &turn, utc_now());

                let typed = typed_result(&payload, &worker_session);
                let wire = AgentResultWire::from_payload(&payload, mode, &worker_session)
                    .unwrap_or_else(|_| AgentResultWire::failure(&worker_session, mode));
                {
                    let mut payloads = payloads.lock().unwrap_or_else(|poison| poison.into_inner());
                    payloads.insert(started_run_id, RunPayload::Final(wire));
                }
                let _ = registry.finish(started_run_id, typed);
            });
        if let Err(error) = started {
            self.payloads().remove(&run_id);
            return Err(error);
        }
        Ok(AgentRunStartedWire {
            run_id: run_id.to_string(),
            session_id: session,
        })
    }

    // ------------------------------------------------------------------
    // Run inspection and cancellation
    // ------------------------------------------------------------------

    pub(crate) fn events(&self, run_id: &str, cursor: u64) -> Result<AgentRunPageWire> {
        let run_id = parse_run_id(run_id)?;
        let page = self.registry.read(run_id, cursor)?;
        let result = if page.done {
            let payload = self.payloads().get(&run_id).cloned();
            match payload {
                Some(RunPayload::Final(wire)) => Some(wire),
                Some(RunPayload::Pending(mode)) => page
                    .result
                    .as_ref()
                    .map(|result| AgentResultWire::from_typed(result, mode)),
                None => page
                    .result
                    .as_ref()
                    .map(|result| AgentResultWire::from_typed(result, AgentMode::Auto)),
            }
        } else {
            None
        };
        Ok(AgentRunPageWire {
            run_id: run_id.to_string(),
            cursor: page.cursor,
            events: page.events.iter().map(AgentEventWire::from).collect(),
            done: page.done,
            result,
        })
    }

    pub(crate) fn cancel(&self, run_id: &str) -> Result<AgentCancelWire> {
        let run_id = parse_run_id(run_id)?;
        let cancelled = self.registry.cancel(run_id)?;
        Ok(AgentCancelWire {
            cancelled: cancelled.cancelled,
        })
    }

    // ------------------------------------------------------------------
    // Audit and persisted history
    // ------------------------------------------------------------------

    pub(crate) fn audit(&self, session_id: Option<&str>, limit: u32) -> Result<Value> {
        if !(1..=MAX_AUDIT_PAGE_LIMIT).contains(&limit) {
            return Err(IwError::validation(
                "limit",
                format!("limit must be between 1 and {MAX_AUDIT_PAGE_LIMIT}"),
            )
            .with_detail("max", MAX_AUDIT_PAGE_LIMIT));
        }
        let records = self.audit.list(session_id, limit)?;
        Ok(Value::Array(
            records.iter().map(|record| record.to_json()).collect(),
        ))
    }

    pub(crate) fn list_sessions(&self, limit: u32, offset: u32) -> Result<AgentSessionListWire> {
        let page = self
            .db
            .read(|connection| list_sessions_page(connection, limit, offset))?;
        Ok(AgentSessionListWire::from(&page))
    }

    pub(crate) fn get_session(&self, session_id: &str) -> Result<AgentSessionDetailWire> {
        let detail = self
            .db
            .read(|connection| get_session(connection, session_id))?;
        AgentSessionDetailWire::try_from(&detail)
    }

    // ------------------------------------------------------------------
    // Shutdown
    // ------------------------------------------------------------------

    /// Cancel every in-flight run and wait briefly for its worker. Late event
    /// appends or completions are no-ops after the registry is cleared, and the
    /// worker still gets its best-effort terminal history turn.
    pub(crate) fn shutdown(&self) {
        self.registry.close();
        self.payloads().clear();
    }
}

impl Drop for AgentRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ----------------------------------------------------------------------
// Facade methods on IwCore
// ----------------------------------------------------------------------

impl IwCore {
    /// Answer one question with the tool-orchestrated agent (or the offline
    /// deterministic plan) and return the Python-shaped payload.
    ///
    /// `mode` is the typed request mode (`auto`, `llm`, `deterministic`).
    /// `confirmed_tools` is the explicit write grant: the service stays
    /// read-only unless one of the write tools (`info_capture`, `info_update`)
    /// is confirmed, and a high-risk update still requires its own entry.
    /// `agent_ask` never writes conversation history.
    ///
    /// # Errors
    ///
    /// `validation_error` for a bad question/session/limit/confirmation name,
    /// `llm_unavailable` when the LLM path is explicitly requested without a
    /// provider, plus provider/RAG/storage errors.
    pub fn agent_ask(
        &self,
        question: &str,
        session_id: Option<&str>,
        mode: AgentMode,
        limit: u32,
        confirmed_tools: &BTreeSet<String>,
    ) -> Result<Value> {
        let wire = self.agent_ask_wire(question, session_id, mode, limit, confirmed_tools)?;
        to_value("agent answer", &wire)
    }

    /// The typed result behind [`IwCore::agent_ask`].
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_ask`].
    pub(crate) fn agent_ask_wire(
        &self,
        question: &str,
        session_id: Option<&str>,
        mode: AgentMode,
        limit: u32,
        confirmed_tools: &BTreeSet<String>,
    ) -> Result<AgentResultWire> {
        let wire = self
            .agent_runtime()
            .ask(question, session_id, mode, limit, confirmed_tools)?;
        // Exactly one top-level `ask` behaviour event; the agent's internal
        // info/memory tool calls are never captured as user actions.
        self.record_ask_event(question, &SearchFilters::none(), session_id);
        Ok(wire)
    }

    /// Validate synchronously, persist the user turn and start a background run.
    ///
    /// Returns `{"run_id": "run-<uuid>", "session_id": "..."}` immediately.
    /// Generated session ids are `agent-<uuid>`; a supplied id must already
    /// match the persisted history shape. The run is created read-only.
    ///
    /// # Errors
    ///
    /// `validation_error` for a bad question/session/limit before anything is
    /// written; storage errors while persisting the user turn; provider
    /// configuration errors; `internal_error` if the worker thread cannot be
    /// spawned.
    pub fn agent_start(
        &self,
        question: &str,
        session_id: Option<&str>,
        mode: AgentMode,
        limit: u32,
    ) -> Result<Value> {
        to_value(
            "agent run receipt",
            &self.agent_start_wire(question, session_id, mode, limit)?,
        )
    }

    /// The typed receipt behind [`IwCore::agent_start`].
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_start`].
    pub(crate) fn agent_start_wire(
        &self,
        question: &str,
        session_id: Option<&str>,
        mode: AgentMode,
        limit: u32,
    ) -> Result<AgentRunStartedWire> {
        let started = self
            .agent_runtime()
            .start(question, session_id, mode, limit)?;
        // One top-level `ask` event for the streaming entry point, recorded
        // after the run and its user turn were accepted.
        self.record_ask_event(question, &SearchFilters::none(), session_id);
        Ok(started)
    }

    /// Copy the events after `cursor` plus the terminal result. Never waits for
    /// the model; an unknown/expired run is `agent_run_not_found`.
    ///
    /// # Errors
    ///
    /// `agent_run_not_found` for an unknown, expired or closed run.
    pub fn agent_events(&self, run_id: &str, cursor: u64) -> Result<Value> {
        to_value("agent event page", &self.agent_events_wire(run_id, cursor)?)
    }

    /// The typed page behind [`IwCore::agent_events`].
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_events`].
    pub(crate) fn agent_events_wire(&self, run_id: &str, cursor: u64) -> Result<AgentRunPageWire> {
        self.agent_runtime().events(run_id, cursor)
    }

    /// Ask a running run to stop; `cancelled` is `false` once it already ended.
    ///
    /// # Errors
    ///
    /// `agent_run_not_found` for an unknown, expired or closed run.
    pub fn agent_cancel(&self, run_id: &str) -> Result<Value> {
        to_value("agent cancel result", &self.agent_cancel_wire(run_id)?)
    }

    /// The typed receipt behind [`IwCore::agent_cancel`].
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_cancel`].
    pub(crate) fn agent_cancel_wire(&self, run_id: &str) -> Result<AgentCancelWire> {
        self.agent_runtime().cancel(run_id)
    }

    /// Recent tool-audit rows (newest first), optionally filtered by session.
    ///
    /// Returned arguments are masked/truncated by `iw-agent`; no secret, raw
    /// payload or absolute path is stored. `limit` is 1–200.
    ///
    /// # Errors
    ///
    /// `validation_error` for a limit outside 1–200 or an invalid session id;
    /// `storage_error` when SQLite fails.
    pub fn agent_audit(&self, session_id: Option<&str>, limit: u32) -> Result<Value> {
        self.agent_runtime().audit(session_id, limit)
    }

    /// One page of persisted streaming-agent sessions, most recently used first
    /// (`updated_at DESC, session_id DESC`). `limit` is 1–100.
    ///
    /// # Errors
    ///
    /// `validation_error` for a limit outside 1–100; `storage_error`.
    pub fn list_agent_sessions(&self, limit: u32, offset: u32) -> Result<Value> {
        to_value(
            "agent session list",
            &self.list_agent_sessions_wire(limit, offset)?,
        )
    }

    /// The typed page behind [`IwCore::list_agent_sessions`].
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::list_agent_sessions`].
    pub(crate) fn list_agent_sessions_wire(
        &self,
        limit: u32,
        offset: u32,
    ) -> Result<AgentSessionListWire> {
        self.agent_runtime().list_sessions(limit, offset)
    }

    /// One persisted conversation with its messages in sequence order.
    ///
    /// Read-only: it never changes `updated_at`. An unknown session is
    /// `agent_session_not_found`.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid id; `agent_session_not_found` for an
    /// unknown session; `storage_error`.
    pub fn get_agent_session(&self, session_id: &str) -> Result<Value> {
        to_value("agent session", &self.get_agent_session_wire(session_id)?)
    }

    /// The typed detail behind [`IwCore::get_agent_session`].
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::get_agent_session`].
    pub(crate) fn get_agent_session_wire(
        &self,
        session_id: &str,
    ) -> Result<AgentSessionDetailWire> {
        self.agent_runtime().get_session(session_id)
    }

    /// Stop every in-flight streaming agent run, then the desktop worker pool.
    ///
    /// The order is the M7 lifecycle contract: agent runs keep their partial
    /// text and terminal history first, and only afterwards are the background
    /// workers joined and the `jobs.worker` lock released. The database and
    /// other use cases stay usable; the full process lifecycle belongs to the
    /// desktop shell, which calls this from its exit handler.
    pub fn shutdown(&self) {
        self.agent_runtime().shutdown();
        // The pool has no panic-free join guarantee; the errors are only
        // observable through an explicit `stop_worker` call.
        let _ = self.stop_worker();
    }
}

// ----------------------------------------------------------------------
// Wire conversion
// ----------------------------------------------------------------------

fn timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Micros, false)
}

fn parse_run_id(value: &str) -> Result<AgentRunId> {
    match AgentRunId::parse(value, "run_id") {
        Ok(run_id) => Ok(run_id),
        // The RPC contract treats an unknown/malformed id like an expired run
        // (Python's registry is a plain map lookup).
        Err(_) => Err(IwError::agent_run_not_found(value)),
    }
}

fn generated_session_id() -> String {
    let run_id = new_run_id().to_string();
    match run_id.strip_prefix(AgentRunId::PREFIX) {
        Some(suffix) => format!("agent-{suffix}"),
        None => format!("agent-{run_id}"),
    }
}

fn write_mode_requested(confirmed_tools: &BTreeSet<String>) -> bool {
    confirmed_tools
        .iter()
        .any(|name| WRITE_TOOLS.contains(&name.trim()))
}

fn failure_payload(session_id: &str, mode: AgentMode) -> Value {
    json!({
        "mode": mode.as_str(),
        "status": RunStatus::LlmUnavailable.as_str(),
        "answer": Value::Null,
        "citations": [],
        "steps": 0,
        "tool_trace": [],
        "session_id": session_id,
    })
}

fn payload_citations(payload: &Value) -> Vec<JsonMap> {
    payload
        .get("citations")
        .and_then(Value::as_array)
        .map(|citations| {
            citations
                .iter()
                .filter_map(|citation| match citation {
                    Value::Object(map) => Some(map.clone()),
                    _other => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Rebuild the frozen [`AgentRunResult`] from the service payload so the run
/// registry can store it. Only the registry bounds/eviction need this typed
/// value; the wire result keeps the facade's `mode`/`citations`.
fn typed_result(payload: &Value, session_id: &str) -> AgentRunResult {
    let status = match payload.get("status").and_then(Value::as_str) {
        Some(value) => RunStatus::parse(value).unwrap_or(RunStatus::LlmUnavailable),
        None => RunStatus::LlmUnavailable,
    };
    let tool_trace = payload
        .get("tool_trace")
        .and_then(Value::as_array)
        .map(|records| {
            records
                .iter()
                .filter_map(|record| match record {
                    Value::Object(map) => Some(trace_record(map)),
                    _other => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let messages = payload
        .get("messages")
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .filter_map(|message| match message {
                    Value::Object(map) => Some(map.clone()),
                    _other => None,
                })
                .collect()
        })
        .unwrap_or_default();
    AgentRunResult {
        status,
        answer: payload
            .get("answer")
            .and_then(Value::as_str)
            .map(str::to_owned),
        steps: payload
            .get("steps")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(0),
        tool_trace,
        session_id: payload
            .get("session_id")
            .and_then(Value::as_str)
            .map_or_else(|| session_id.to_owned(), str::to_owned),
        messages,
    }
}

fn trace_record(map: &serde_json::Map<String, Value>) -> ToolCallRecord {
    let risk = match map.get("risk").and_then(Value::as_str) {
        Some(value) => Risk::parse(value).unwrap_or(Risk::Read),
        None => Risk::Read,
    };
    let arguments = match map.get("arguments") {
        Some(Value::Object(arguments)) => arguments.clone(),
        _other => JsonMap::new(),
    };
    ToolCallRecord {
        name: map
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        ok: map.get("ok").and_then(Value::as_bool).unwrap_or(false),
        error_code: map
            .get("error_code")
            .and_then(Value::as_str)
            .map(str::to_owned),
        confirmed: map
            .get("confirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        arguments,
        risk,
    }
}

// ----------------------------------------------------------------------
// Job payloads for the tools
// ----------------------------------------------------------------------

/// The Python `Job.to_dict()` shape used by the `info_job_status` tool and the
/// administrative job facades.
pub(crate) fn job_json(job: &Job) -> Value {
    json!({
        "id": job.id().to_string(),
        "item_id": job.item_id().map(|item_id| item_id.to_string()),
        "subject_type": job.subject_type().as_str(),
        "subject_id": job.subject_id(),
        "item_revision": job.item_revision(),
        "index_generation": job.index_generation(),
        "embedding_generation": job.embedding_generation(),
        "type": job.job_type().as_str(),
        "status": job.status().as_str(),
        "priority": job.priority(),
        "idempotency_key": job.idempotency_key(),
        "attempts": job.attempts(),
        "max_attempts": job.max_attempts(),
        "lease_expires_at": job.lease_expires_at().map(timestamp),
        "next_attempt_at": job.next_attempt_at().map(timestamp),
        "progress": job.progress(),
        "error_code": job.error_code(),
        "error_message": job.error_message(),
        "created_at": timestamp(job.created_at()),
        "updated_at": timestamp(job.updated_at()),
        "started_at": job.started_at().map(timestamp),
        "finished_at": job.finished_at().map(timestamp),
    })
}

// ----------------------------------------------------------------------
// Item metadata update (optimistic concurrency)
// ----------------------------------------------------------------------

#[derive(Debug, Default)]
struct MetadataPatch {
    title: Option<String>,
    summary: Option<Option<String>>,
    category: Option<Option<String>>,
    tags: Option<Vec<String>>,
    cloud_policy: Option<CloudPolicy>,
    provided: usize,
}

fn decode_metadata_patch(patch: &JsonMap) -> Result<MetadataPatch> {
    let mut decoded = MetadataPatch::default();
    for (key, value) in patch {
        match key.as_str() {
            "title" => {
                if value.is_null() {
                    continue;
                }
                let Some(text) = value.as_str() else {
                    return Err(IwError::validation("title", "title must be text"));
                };
                decoded.title = Some(text.to_owned());
                decoded.provided += 1;
            }
            "summary" => {
                if value.is_null() {
                    continue;
                }
                let Some(text) = value.as_str() else {
                    return Err(IwError::validation("summary", "summary must be text"));
                };
                let cleaned = text.trim();
                if cleaned.chars().count() > MAX_SUMMARY_CHARS {
                    return Err(IwError::validation(
                        "summary",
                        format!("summary must be at most {MAX_SUMMARY_CHARS} characters"),
                    ));
                }
                decoded.summary = Some(if cleaned.is_empty() {
                    None
                } else {
                    Some(cleaned.to_owned())
                });
                decoded.provided += 1;
            }
            "category" => {
                if value.is_null() {
                    continue;
                }
                let Some(text) = value.as_str() else {
                    return Err(IwError::validation("category", "category must be text"));
                };
                let cleaned = text.trim();
                decoded.category = Some(if cleaned.is_empty() {
                    None
                } else {
                    Some(cleaned.to_owned())
                });
                decoded.provided += 1;
            }
            "tags" => {
                if value.is_null() {
                    continue;
                }
                let Value::Array(items) = value else {
                    return Err(IwError::validation(
                        "tags",
                        "tags must be a list of strings",
                    ));
                };
                let mut tags = Vec::with_capacity(items.len());
                for item in items {
                    let Some(tag) = item.as_str() else {
                        return Err(IwError::validation(
                            "tags",
                            "tags must be a list of strings",
                        ));
                    };
                    tags.push(tag.to_owned());
                }
                decoded.tags = Some(tags);
                decoded.provided += 1;
            }
            "cloud_policy" => {
                if value.is_null() {
                    continue;
                }
                let Some(text) = value.as_str() else {
                    return Err(IwError::validation(
                        "cloud_policy",
                        "cloud_policy must be text",
                    ));
                };
                decoded.cloud_policy = Some(CloudPolicy::parse(text, "cloud_policy")?);
                decoded.provided += 1;
            }
            // Unknown patch fields are ignored exactly like the Python tool
            // handler; only the whitelisted metadata can ever be written.
            _other => {}
        }
    }
    if decoded.provided == 0 {
        return Err(IwError::validation(
            "title",
            "provide at least one field to update",
        ));
    }
    Ok(decoded)
}

fn patched_item(current: &Item, patch: &MetadataPatch, now: DateTime<Utc>) -> Result<Item> {
    let Some(revision) = current.current_revision().checked_add(1) else {
        return Err(IwError::internal("item revision overflow"));
    };
    let title = patch
        .title
        .as_deref()
        .map_or_else(|| current.title().to_owned(), str::to_owned);
    let summary = match &patch.summary {
        Some(summary) => summary.as_deref(),
        None => current.summary(),
    };
    let category = match &patch.category {
        Some(category) => category.as_deref(),
        None => current.category(),
    };
    let tags = patch
        .tags
        .clone()
        .unwrap_or_else(|| current.tags().to_vec());
    Item::from_parts(
        current.id(),
        &title,
        current.primary_type(),
        current.security_level(),
        patch.cloud_policy.unwrap_or(current.cloud_policy()),
        revision,
        current.created_at(),
        now,
        summary,
        current.deleted_at(),
        category,
        &tags,
        current.format().map(|format| format.as_str()),
    )
}

fn patch_changes_json(patch: &MetadataPatch, updated: &Item) -> Value {
    let mut changes = JsonMap::new();
    if patch.title.is_some() {
        changes.insert(
            "title".to_owned(),
            Value::String(updated.title().to_owned()),
        );
    }
    if patch.summary.is_some() {
        changes.insert(
            "summary".to_owned(),
            updated
                .summary()
                .map_or(Value::Null, |value| Value::String(value.to_owned())),
        );
    }
    if patch.category.is_some() {
        changes.insert(
            "category".to_owned(),
            updated
                .category()
                .map_or(Value::Null, |value| Value::String(value.to_owned())),
        );
    }
    if patch.tags.is_some() {
        changes.insert(
            "tags".to_owned(),
            Value::Array(updated.tags().iter().cloned().map(Value::String).collect()),
        );
    }
    if patch.cloud_policy.is_some() {
        changes.insert(
            "cloud_policy".to_owned(),
            Value::String(updated.cloud_policy().as_str().to_owned()),
        );
    }
    Value::Object(changes)
}

/// Update whitelisted item metadata with optimistic concurrency.
///
/// Mirrors the Python service: a stale `expected_revision` is a
/// `revision_conflict` before any write, the item revision is incremented, a
/// revision marker records the patch, a new canonical document revision keeps
/// chunk titles/citations coherent and an embedding job is enqueued in the same
/// transaction. The returned payload is the item-detail shape the write tool
/// projects.
pub(crate) fn update_item_use_case(
    db: &Db,
    chunker: &TextChunker,
    raw_item_id: &str,
    expected_revision: u32,
    patch: &JsonMap,
) -> Result<Value> {
    let item_id = ItemId::parse(raw_item_id, "item_id")?;
    if expected_revision < 1 {
        return Err(IwError::validation(
            "expected_revision",
            "expected_revision must be a positive integer",
        ));
    }
    let decoded = decode_metadata_patch(patch)?;
    let now = utc_now();
    db.write(|transaction| {
        let latest = repositories::latest_document(transaction, item_id)?;
        let updated = repositories::update_item_with_revision_guard(
            transaction,
            item_id,
            expected_revision,
            |current| patched_item(current, &decoded, now),
        )?;
        // `iw-storage::repositories::update_item` intentionally keeps the
        // immutable item columns (including `cloud_policy`) out of its UPDATE;
        // the explicit policy change is applied in this same transaction, so a
        // failure still rolls back the revision, document and jobs together.
        if decoded.cloud_policy.is_some()
            && !repositories::update_item_cloud_policy(
                transaction,
                item_id,
                updated.cloud_policy(),
            )?
        {
            return Err(IwError::item_not_found(item_id));
        }
        let mut revision_patch = JsonMap::new();
        revision_patch.insert(
            "operation".to_owned(),
            Value::String("update_item".to_owned()),
        );
        revision_patch.insert("fields".to_owned(), patch_changes_json(&decoded, &updated));
        let revision = Revision::from_parts(
            RevisionId::new_v7(),
            item_id,
            updated.current_revision(),
            revision_patch,
            ActorKind::User,
            now,
        )?;
        repositories::add_revision(transaction, &revision)?;
        if let Some(latest) = latest {
            let document = Document::from_parts(
                DocumentId::new_v7(),
                item_id,
                updated.current_revision(),
                latest.canonical_text(),
                latest.parser_id(),
                latest.parser_version(),
                latest.content_hash(),
                now,
                latest.source_locator(),
            )?;
            repositories::add_document(transaction, &document, updated.title())?;
            let generation = index::active_generation(transaction)?;
            index::index_document_in_transaction(transaction, chunker, &document, generation)?;
            let _ = JobQueue::enqueue_in(
                transaction,
                item_id,
                JobType::EmbedDocument,
                limits::DERIVED_JOB_PRIORITY,
                limits::DEFAULT_MAX_ATTEMPTS,
                None,
                now,
            )?;
        }
        // Every metadata update is a new item revision for the semantic
        // pipeline, even when there is no document to re-index: classification,
        // relations and narratives all read the current item. The derived
        // classification itself never calls this use case, so this cannot loop.
        JobQueue::enqueue_in(
            transaction,
            item_id,
            JobType::ProcessPipeline,
            limits::PIPELINE_JOB_PRIORITY,
            limits::DEFAULT_MAX_ATTEMPTS,
            None,
            now,
        )?;
        Ok(())
    })?;
    let detail = db.snapshot(|connection| repositories::item_detail(connection, item_id, false))?;
    let Some(detail) = detail else {
        return Err(IwError::internal("updated item is missing"));
    };
    Ok(item_detail_json(&detail))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use iw_domain::ErrorCode;
    use iw_rag::{ChatReply, ToolCall};
    use iw_testkit::TempDataDir;
    use serde_json::json;

    use super::*;

    // ------------------------------------------------------------------
    // Fixture and fake providers
    // ------------------------------------------------------------------

    struct Fixture {
        core: IwCore,
        _dir: TempDataDir,
    }

    fn fixture() -> Fixture {
        let dir = TempDataDir::new();
        let core = IwCore::open(Some(dir.path())).expect("open the core");
        Fixture { core, _dir: dir }
    }

    fn capture_budget(core: &IwCore) -> (String, u32) {
        let captured = core
            .capture_text(CaptureTextInput {
                text: "项目预算为 1000 元，由财务确认。".to_owned(),
                title: Some("预算".to_owned()),
                security_level: None,
                item_type: None,
                source_app: None,
                metadata: None,
                cloud_policy: None,
            })
            .expect("capture the budget note");
        (captured.item.id, captured.item.revision)
    }

    fn json_map(value: Value) -> JsonMap {
        match value {
            Value::Object(map) => map,
            _other => JsonMap::new(),
        }
    }

    fn tool_reply(name: &str, arguments: Value) -> ChatReply {
        ChatReply {
            text: None,
            tool_calls: vec![ToolCall {
                id: "call-1".to_owned(),
                name: name.to_owned(),
                arguments: json_map(arguments),
            }],
        }
    }

    fn text_reply(text: &str) -> ChatReply {
        ChatReply {
            text: Some(text.to_owned()),
            tool_calls: Vec::new(),
        }
    }

    /// A provider that emits one delta, reports it, then either waits for the
    /// cancellation flag or (after `release`) emits the rest and ends.
    struct GateChatProvider {
        first_sent: Sender<()>,
        cancelled: Sender<()>,
        release: AtomicBool,
    }

    impl GateChatProvider {
        fn new() -> (Self, Receiver<()>, Receiver<()>) {
            let (first_tx, first_rx) = mpsc::channel();
            let (cancel_tx, cancel_rx) = mpsc::channel();
            (
                Self {
                    first_sent: first_tx,
                    cancelled: cancel_tx,
                    release: AtomicBool::new(false),
                },
                first_rx,
                cancel_rx,
            )
        }
    }

    impl ChatProvider for GateChatProvider {
        fn provider_id(&self) -> &str {
            "gate-chat"
        }

        fn model(&self) -> &str {
            "gate-model"
        }

        fn supports_tools(&self) -> bool {
            true
        }

        fn available(&self) -> bool {
            true
        }

        fn chat(&self, _messages: &[JsonMap], _tools: Option<&[JsonMap]>) -> Result<ChatReply> {
            Err(IwError::new(
                ErrorCode::LlmProviderError,
                "this fake provider only streams",
            ))
        }

        fn chat_stream(
            &self,
            _messages: &[JsonMap],
            _tools: Option<&[JsonMap]>,
            on_text: &mut dyn FnMut(&str),
            cancel: &dyn Fn() -> bool,
        ) -> Result<ChatReply> {
            on_text("first");
            let _ = self.first_sent.send(());
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if cancel() {
                    let _ = self.cancelled.send(());
                    return Err(IwError::new(ErrorCode::LlmCancelled, "cancelled"));
                }
                if self.release.load(Ordering::SeqCst) {
                    on_text(" second");
                    return Ok(ChatReply {
                        text: Some("first second".to_owned()),
                        tool_calls: Vec::new(),
                    });
                }
                sleep(Duration::from_millis(2));
            }
            Err(IwError::new(
                ErrorCode::LlmProviderError,
                "gate was never released",
            ))
        }
    }

    /// A provider that serves a fixed script of non-streaming replies; the
    /// engine's default `chat_stream` fallback delivers each final text once.
    struct ScriptedChatProvider {
        replies: Mutex<VecDeque<ChatReply>>,
    }

    impl ScriptedChatProvider {
        fn new(replies: Vec<ChatReply>) -> Self {
            Self {
                replies: Mutex::new(replies.into()),
            }
        }
    }

    impl ChatProvider for ScriptedChatProvider {
        fn provider_id(&self) -> &str {
            "scripted-chat"
        }

        fn model(&self) -> &str {
            "scripted-model"
        }

        fn supports_tools(&self) -> bool {
            true
        }

        fn available(&self) -> bool {
            true
        }

        fn chat(&self, _messages: &[JsonMap], _tools: Option<&[JsonMap]>) -> Result<ChatReply> {
            let mut replies = self
                .replies
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            replies
                .pop_front()
                .ok_or_else(|| IwError::new(ErrorCode::LlmProviderError, "script exhausted"))
        }
    }

    fn wire_value<T: serde::Serialize>(wire: &T) -> Value {
        serde_json::to_value(wire).expect("typed wire payload")
    }

    fn wait_for_done(runtime: &AgentRuntime, run_id: &str, cursor: u64) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut cursor = cursor;
        loop {
            let page = wire_value(&runtime.events(run_id, cursor).expect("run page"));
            cursor = page["cursor"].as_u64().expect("cursor");
            if page["done"].as_bool() == Some(true) {
                return page["result"].clone();
            }
            assert!(Instant::now() < deadline, "run did not finish in time");
            sleep(Duration::from_millis(2));
        }
    }

    fn audit_rows(core: &IwCore, session: &str) -> Vec<Value> {
        core.agent_audit(Some(session), 50)
            .expect("audit page")
            .as_array()
            .expect("audit rows")
            .clone()
    }

    // ------------------------------------------------------------------
    // Streaming and cancellation
    // ------------------------------------------------------------------

    #[test]
    fn streaming_llm_text_is_incremental_and_finishes_with_history() {
        let fixture = fixture();
        let (provider, first_rx, _cancel_rx) = GateChatProvider::new();
        let gate = Arc::new(provider);
        let runtime = fixture.core.agent_with_provider_for_tests(gate.clone());
        let started = runtime
            .start("Question", Some("session-stream"), AgentMode::Llm, 8)
            .expect("start");
        let run_id = started.run_id;
        first_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first delta");

        // `agent_events` copies what is already recorded and never waits for
        // the provider that is still blocked mid-stream.
        let read_started = Instant::now();
        let page = wire_value(&runtime.events(&run_id, 0).expect("first page"));
        assert!(read_started.elapsed() < Duration::from_millis(500));
        assert_eq!(page["done"], false);
        assert_eq!(page["cursor"], 1);
        assert_eq!(
            page["events"].as_array().expect("events"),
            &vec![json!({"type": "text", "text": "first"})]
        );
        assert_eq!(page["result"], Value::Null);
        let cursor = page["cursor"].as_u64().expect("cursor");

        gate.release.store(true, Ordering::SeqCst);
        let result = wait_for_done(&runtime, &run_id, cursor);
        assert_eq!(result["status"], "answered");
        assert_eq!(result["mode"], "llm");
        assert_eq!(result["answer"], "first second");
        let tail = wire_value(&runtime.events(&run_id, cursor).expect("tail page"));
        assert_eq!(
            tail["events"].as_array().expect("tail events"),
            &vec![json!({"type": "text", "text": " second"})]
        );

        let detail = fixture
            .core
            .get_agent_session("session-stream")
            .expect("detail");
        let messages = detail["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[1]["role"], "agent");
        assert_eq!(messages[1]["status"], "answered");
        assert_eq!(messages[1]["content"], "first second");
        assert_eq!(messages[1]["mode"], "llm");
    }

    #[test]
    fn cancel_keeps_the_partial_text_and_persists_a_cancelled_turn() {
        let fixture = fixture();
        let (provider, first_rx, cancel_rx) = GateChatProvider::new();
        let runtime = fixture
            .core
            .agent_with_provider_for_tests(Arc::new(provider));
        let started = runtime
            .start("Question", Some("session-cancel"), AgentMode::Llm, 8)
            .expect("start");
        let run_id = started.run_id;
        first_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first delta");

        assert!(runtime.cancel(&run_id).expect("cancel").cancelled);
        cancel_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("provider observed cancellation");
        let result = wait_for_done(&runtime, &run_id, 0);
        assert_eq!(result["status"], "cancelled");
        assert_eq!(result["answer"], "first");
        assert_eq!(result["mode"], "llm");
        assert!(!runtime.cancel(&run_id).expect("cancel again").cancelled);

        let detail = fixture
            .core
            .get_agent_session("session-cancel")
            .expect("detail");
        let messages = detail["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["status"], "cancelled");
        assert_eq!(messages[1]["content"], "first");
        assert_eq!(messages[1]["mode"], "llm");
    }

    #[test]
    fn shutdown_cancels_in_flight_runs_and_removes_their_run_pages() {
        let fixture = fixture();
        let (provider, first_rx, cancel_rx) = GateChatProvider::new();
        let runtime = fixture
            .core
            .agent_with_provider_for_tests(Arc::new(provider));
        let started = runtime
            .start("Question", Some("session-shutdown"), AgentMode::Llm, 8)
            .expect("start");
        let run_id = started.run_id;
        first_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first delta");

        runtime.shutdown();
        cancel_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("shutdown must reach the provider");
        let error = runtime.events(&run_id, 0).expect_err("closed run");
        assert_eq!(error.code(), ErrorCode::AgentRunNotFound);
        let error = runtime
            .start(
                "after shutdown",
                Some("session-closed"),
                AgentMode::Deterministic,
                8,
            )
            .expect_err("closed runtime must reject new work");
        assert_eq!(error.code(), ErrorCode::ServiceClosed);

        // The worker still wrote its best-effort cancelled turn before exiting.
        let detail = fixture
            .core
            .get_agent_session("session-shutdown")
            .expect("detail");
        let messages = detail["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["status"], "cancelled");
        assert_eq!(messages[1]["content"], "first");
    }

    // ------------------------------------------------------------------
    // Write tools: default denial, confirmation and audit
    // ------------------------------------------------------------------

    #[test]
    fn write_tools_are_denied_by_default_and_confirmed_updates_are_audited() {
        let fixture = fixture();
        let (item_id, revision) = capture_budget(&fixture.core);

        // 1. Default composition is read-only: the write tool is not
        //    registered, the attempt is audited and the item is untouched.
        let denied_provider = ScriptedChatProvider::new(vec![
            tool_reply(
                "info_update",
                json!({
                    "item_id": item_id,
                    "expected_revision": revision,
                    "patch": {
                        "title": "C:\\Users\\alice\\secret.txt",
                        "summary": "api_key=sk-live-123456",
                    },
                }),
            ),
            text_reply("done"),
        ]);
        let denied_runtime = fixture
            .core
            .agent_with_provider_for_tests(Arc::new(denied_provider));
        let denied = wire_value(
            &denied_runtime
                .ask(
                    "更新标题",
                    Some("session-write-deny"),
                    AgentMode::Llm,
                    8,
                    &BTreeSet::new(),
                )
                .expect("denied ask"),
        );
        assert_eq!(denied["status"], "answered");
        assert_eq!(denied["mode"], "llm");
        assert!(denied["citations"].as_array().is_some_and(Vec::is_empty));
        let trace = denied["tool_trace"].as_array().expect("trace");
        assert_eq!(trace.len(), 1);
        assert_eq!(trace[0]["name"], "info_update");
        assert_eq!(trace[0]["ok"], false);
        assert_eq!(trace[0]["error_code"], "tool_not_found");

        let unchanged = fixture
            .core
            .get_item(&item_id)
            .expect("item")
            .expect("present");
        assert_eq!(unchanged.revision, revision);
        assert_eq!(unchanged.title, "预算");

        let rows = audit_rows(&fixture.core, "session-write-deny");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["tool"], "info_update");
        assert_eq!(rows[0]["outcome"], "denied");
        assert_eq!(rows[0]["error_code"], "tool_not_found");
        assert_eq!(rows[0]["confirmed"], false);
        let rendered = rows[0].to_string();
        assert!(
            rendered.contains("<path>"),
            "paths are redacted: {rendered}"
        );
        assert!(
            rendered.contains("<secret>"),
            "secrets are redacted: {rendered}"
        );
        assert!(!rendered.contains("alice"));
        assert!(!rendered.contains("sk-live"));

        // 2. An explicit write-tool confirmation enables the write service;
        //    the high-risk update itself was confirmed, so it executes.
        let confirmed_provider = ScriptedChatProvider::new(vec![
            tool_reply(
                "info_update",
                json!({
                    "item_id": item_id,
                    "expected_revision": revision,
                    "patch": {"title": "预算修订"},
                }),
            ),
            text_reply("done"),
        ]);
        let confirmed_runtime = fixture
            .core
            .agent_with_provider_for_tests(Arc::new(confirmed_provider));
        let confirmed = wire_value(
            &confirmed_runtime
                .ask(
                    "更新标题",
                    Some("session-write-ok"),
                    AgentMode::Llm,
                    8,
                    &BTreeSet::from(["info_update".to_owned()]),
                )
                .expect("confirmed ask"),
        );
        assert_eq!(confirmed["status"], "answered");
        let trace = confirmed["tool_trace"].as_array().expect("trace");
        assert_eq!(trace[0]["ok"], true);
        assert_eq!(trace[0]["confirmed"], true);
        assert_eq!(trace[0]["risk"], "high_write");

        let updated = fixture
            .core
            .get_item(&item_id)
            .expect("item")
            .expect("present");
        assert_eq!(updated.revision, revision + 1);
        assert_eq!(updated.title, "预算修订");

        let rows = audit_rows(&fixture.core, "session-write-ok");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["outcome"], "ok");
        assert_eq!(rows[0]["confirmed"], true);
        assert!(rows[0]["error_code"].is_null());
    }

    #[test]
    fn high_risk_write_needs_its_own_confirmation() {
        let fixture = fixture();
        let (item_id, revision) = capture_budget(&fixture.core);
        let provider = ScriptedChatProvider::new(vec![
            tool_reply(
                "info_update",
                json!({
                    "item_id": item_id,
                    "expected_revision": revision,
                    "patch": {"title": "不应写入"},
                }),
            ),
            text_reply("done"),
        ]);
        let runtime = fixture
            .core
            .agent_with_provider_for_tests(Arc::new(provider));
        // Confirming a different write tool enables the write mode but does
        // not confirm the high-risk update.
        let payload = wire_value(
            &runtime
                .ask(
                    "更新标题",
                    Some("session-needs-confirmation"),
                    AgentMode::Llm,
                    8,
                    &BTreeSet::from(["info_capture".to_owned()]),
                )
                .expect("ask"),
        );
        let trace = payload["tool_trace"].as_array().expect("trace");
        assert_eq!(trace[0]["error_code"], "confirmation_required");
        assert_eq!(trace[0]["confirmed"], false);
        let unchanged = fixture
            .core
            .get_item(&item_id)
            .expect("item")
            .expect("present");
        assert_eq!(unchanged.revision, revision);
        assert_eq!(unchanged.title, "预算");

        let rows = audit_rows(&fixture.core, "session-needs-confirmation");
        assert_eq!(rows[0]["outcome"], "needs_confirmation");
        assert_eq!(rows[0]["error_code"], "confirmation_required");
    }

    #[test]
    fn stale_expected_revision_does_not_write_and_is_audited() {
        let fixture = fixture();
        let (item_id, revision) = capture_budget(&fixture.core);
        let provider = ScriptedChatProvider::new(vec![
            tool_reply(
                "info_update",
                json!({
                    "item_id": item_id,
                    "expected_revision": revision + 9,
                    "patch": {"title": "过期写入"},
                }),
            ),
            text_reply("done"),
        ]);
        let runtime = fixture
            .core
            .agent_with_provider_for_tests(Arc::new(provider));
        let payload = wire_value(
            &runtime
                .ask(
                    "更新标题",
                    Some("session-conflict"),
                    AgentMode::Llm,
                    8,
                    &BTreeSet::from(["info_update".to_owned()]),
                )
                .expect("ask"),
        );
        let trace = payload["tool_trace"].as_array().expect("trace");
        assert_eq!(trace[0]["ok"], false);
        assert_eq!(trace[0]["error_code"], "revision_conflict");

        let unchanged = fixture
            .core
            .get_item(&item_id)
            .expect("item")
            .expect("present");
        assert_eq!(unchanged.revision, revision);
        assert_eq!(unchanged.title, "预算");

        let rows = audit_rows(&fixture.core, "session-conflict");
        assert_eq!(rows[0]["outcome"], "error");
        assert_eq!(rows[0]["error_code"], "revision_conflict");
        assert_eq!(rows[0]["confirmed"], true);
    }

    // ------------------------------------------------------------------
    // InfoPort payloads used by the real tools
    // ------------------------------------------------------------------

    #[test]
    fn info_ports_return_tool_ready_json() {
        let fixture = fixture();
        let captured = fixture
            .core
            .capture_text(CaptureTextInput {
                text: "端口收入正文，预算 1000 元。".to_owned(),
                title: Some("端口标题".to_owned()),
                security_level: None,
                item_type: None,
                source_app: None,
                metadata: None,
                cloud_policy: None,
            })
            .expect("capture");
        let item_id = captured.item.id.clone();
        let job_id = captured.job_id.expect("the embed job is enqueued");
        let runtime = fixture
            .core
            .agent_with_provider_for_tests(Arc::new(ScriptedChatProvider::new(Vec::new())));

        let detail = runtime.port.get_item(&item_id).expect("item detail");
        assert_eq!(detail["id"], item_id);
        assert_eq!(detail["title"], "端口标题");
        assert_eq!(detail["primary_type"], "note");
        assert_eq!(detail["current_revision"], 1);
        assert_eq!(detail["security_level"], "normal");
        assert_eq!(detail["cloud_policy"], "cloud_allowed");
        let sources = detail["sources"].as_array().expect("sources");
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0]["kind"], "text");
        assert_eq!(sources[0]["uri"], format!("inline:{item_id}"));
        let documents = detail["documents"].as_array().expect("documents");
        assert_eq!(documents.len(), 1);
        assert_eq!(documents[0]["revision"], 1);
        assert_eq!(detail["latest_document_id"], documents[0]["id"]);
        assert!(documents[0]["canonical_text"]
            .as_str()
            .is_some_and(|text| !text.is_empty()));

        let job = runtime.port.job_status(&job_id).expect("job status");
        assert_eq!(job["id"], job_id);
        assert_eq!(job["item_id"], item_id);
        assert_eq!(job["type"], "embed_document");
        assert_eq!(job["status"], "queued");
        assert_eq!(job["attempts"], 0);

        let port_item = runtime
            .port
            .capture_text("通过端口收入的新正文", Some("端口收入"))
            .expect("port capture");
        assert_eq!(port_item["title"], "端口收入");
        assert!(port_item["id"]
            .as_str()
            .is_some_and(|new_id| new_id != item_id));

        let bad_item = runtime.port.get_item("not-a-uuid").expect_err("bad id");
        assert_eq!(bad_item.code(), ErrorCode::ValidationError);
        let missing = ItemId::new_v7().to_string();
        let missing_error = runtime.port.get_item(&missing).expect_err("missing item");
        assert_eq!(missing_error.code(), ErrorCode::ItemNotFound);
        let bad_job = runtime
            .port
            .job_status("not-a-uuid")
            .expect_err("bad job id");
        assert_eq!(bad_job.code(), ErrorCode::ValidationError);
    }

    // ------------------------------------------------------------------
    // Persistent memory: real read port, scope, audit and isolation
    // ------------------------------------------------------------------

    #[test]
    fn memory_tools_use_the_real_port_with_scope_audit_and_isolation() {
        let fixture = fixture();
        let created = fixture
            .core
            .memory_upsert(
                "note",
                "Budget memory",
                "Quarterly budget is 1000 dollars",
                None,
                None,
                None,
                None,
            )
            .expect("create a memory entry");
        assert_eq!(created["status"], "active");
        let found = fixture
            .core
            .memory_find(&json!({"query": "Budget memory", "limit": 5}))
            .expect("find the entry");
        let reference = found["entries"][0]["ref"]
            .as_str()
            .expect("entry ref")
            .to_owned();

        let provider = ScriptedChatProvider::new(vec![
            tool_reply("memory_find", json!({"query": "Budget memory", "limit": 5})),
            tool_reply("memory_read", json!({"reference": reference})),
            text_reply("The budget is 1000 dollars"),
        ]);
        let runtime = fixture
            .core
            .agent_with_provider_for_tests(Arc::new(provider));
        let service = runtime.service(false).expect("read-only service");
        let names = service.registry().names();
        assert!(names.contains(&"memory_find"));
        assert!(names.contains(&"memory_read"));
        assert!(service.policy().allowed_scopes.contains("memory:read"));

        let payload = wire_value(
            &runtime
                .ask(
                    "What is the budget?",
                    Some("session-memory-port"),
                    AgentMode::Llm,
                    8,
                    &BTreeSet::new(),
                )
                .expect("agent ask"),
        );
        assert_eq!(payload["status"], "answered");
        assert_eq!(payload["answer"], "The budget is 1000 dollars");
        let trace = payload["tool_trace"].as_array().expect("tool trace");
        assert_eq!(trace.len(), 2);
        assert_eq!(trace[0]["name"], "memory_find");
        assert_eq!(trace[0]["ok"], true);
        assert_eq!(trace[1]["name"], "memory_read");
        assert_eq!(trace[1]["ok"], true);

        // Memory content is not authoritative item text: ordinary item/vector
        // retrieval never sees it.
        assert!(fixture
            .core
            .search("Budget", 10)
            .expect("item search")
            .is_empty());

        // The audit trail keeps only numeric budgets, never the query, ref or
        // remembered content; the transcript stays empty for `ask`.
        let rows = audit_rows(&fixture.core, "session-memory-port");
        assert_eq!(rows.len(), 2);
        for row in &rows {
            let rendered = serde_json::to_string(row).expect("audit row");
            assert!(!rendered.contains("Budget memory"));
            assert!(!rendered.contains("Quarterly budget"));
            assert!(!rendered.contains(&reference));
            let arguments = row["arguments"].as_object().expect("audit arguments");
            assert!(arguments
                .keys()
                .all(|key| key == "limit" || key == "offset"));
        }
        assert_eq!(
            fixture
                .core
                .get_agent_session("session-memory-port")
                .expect_err("ask never writes history")
                .code(),
            ErrorCode::AgentSessionNotFound
        );
    }
}
