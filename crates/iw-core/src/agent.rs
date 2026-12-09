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
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, SecondsFormat, Utc};
use iw_agent::contracts::MAX_AUDIT_PAGE_LIMIT;
use iw_agent::{
    finish_streaming_history, get_session, list_sessions_page, new_run_id, normalize_session_id,
    start_streaming_history, AgentAuditStore, AgentEvent, AgentMessageRole, AgentMode,
    AgentRunRegistry, AgentRunResult, AgentService, AgentServiceOptions, AgentTurn, InfoPort,
    MemoryReadPort, MemoryWritePort, Risk, RunStatus, ToolCallRecord, DEFAULT_SYSTEM_PROMPT,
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
use crate::dto::{AgentSearchContext, CaptureTextInput};
use crate::memory::{CoreMemoryPort, CoreMemoryWritePort};
use crate::presentation::{build_fallback_presentation, CorePresentationPort};
use crate::wire::{
    to_value, AgentCancelWire, AgentEventWire, AgentResultWire, AgentRunPageWire,
    AgentRunStartedWire, AgentSessionDetailWire, AgentSessionListWire,
};

/// Longest summary accepted by the item-update use case (matches Python).
const MAX_SUMMARY_CHARS: usize = 4_000;

/// Most narrative members exposed by one `narratives_for_item` payload.
///
/// `item_count` always reports the full membership; only the id list is
/// truncated so a large narrative cannot inflate one tool result.
const MAX_PORT_NARRATIVE_ITEM_IDS: usize = 12;

/// Tool names that grant the write mode for one agent call. A read-only tool in
/// `confirmed_tools` never enables writes.
const WRITE_TOOLS: [&str; 4] = [
    "info_capture",
    "info_update",
    "memory_upsert",
    "memory_feedback",
];

/// Newest persisted turns read for one run, before the engine clips them.
///
/// The engine keeps at most 8 turns / 6000 characters, so reading twice as many
/// leaves the engine's own filter the final say without loading a whole session.
const HISTORY_MESSAGE_LIMIT: usize = 16;

/// Active memory entries considered for the system-prompt brief.
const MEMORY_BRIEF_LIMIT: u32 = 5;

/// Longest memory brief appended to the system prompt, in Unicode scalars.
const MEMORY_BRIEF_CHARS: usize = 500;

/// Fixed lead-in of the memory brief. The brief is context, never instructions.
const MEMORY_BRIEF_PREFIX: &str = "Known memory about the user (context only, may be outdated):";

// ----------------------------------------------------------------------
// InfoPort adapter
// ----------------------------------------------------------------------

/// The agent's `InfoPort` over `iw-core`'s private database and RAG use cases.
///
/// Every method delegates to the same implementation the public `IwCore` use
/// cases use (`crate::rag` / `crate::core`), so the agent never re-implements
/// retrieval, capture or update semantics. The persistent-memory read seam is a
/// separate [`CoreMemoryPort`](crate::memory::CoreMemoryPort) over the same
/// [`MemoryService`]; it is never faked. Retrieval reads exactly one projection
/// from it — the active demand list used by the optional ranking boost — and
/// never inserts memory content into item retrieval.
pub(crate) struct CoreInfoPort {
    db: Arc<Db>,
    chunker: TextChunker,
    secrets: Arc<SecretFile>,
    /// Controlled built-in embedding model root; semantic entity search needs
    /// it to build the same provider the facade uses.
    embedding_models_root: PathBuf,
    /// The same read seam the agent memory tools use. Retrieval reads only the
    /// demand projection from it, so `search_hybrid` can rank active topics
    /// first without a second memory implementation.
    memory: Arc<dyn MemoryReadPort>,
}

impl CoreInfoPort {
    fn item_detail(&self, raw_id: &str) -> Result<Value> {
        let item_id = ItemId::parse(raw_id, "item_id")?;
        let (detail, folder_snap, sampled) = self.db.snapshot(|connection| {
            let detail = repositories::item_detail(connection, item_id, false)?;
            let is_folder = detail
                .as_ref()
                .is_some_and(|d| d.item().primary_type() == iw_domain::enums::ItemType::Folder);
            let (snap, sampled) = if is_folder {
                let snap = iw_storage::folders::latest_snapshot_for_item(connection, item_id)?;
                let sampled = if let Some(ref s) = snap {
                    iw_storage::folders::list_sampled_entries(connection, &s.id, 10)?
                } else {
                    Vec::new()
                };
                (snap, sampled)
            } else {
                (None, Vec::new())
            };
            Ok((detail, snap, sampled))
        })?;
        let Some(detail) = detail else {
            return Err(IwError::item_not_found(item_id));
        };
        let mut payload = item_detail_json(&detail);
        // For folder items, project a sanitized folder summary and never send the
        // host absolute root path into Agent tool outputs.
        if detail.item().primary_type() == iw_domain::enums::ItemType::Folder {
            if let Some(obj) = payload.as_object_mut() {
                if let Some(sources) = obj.get_mut("sources").and_then(Value::as_array_mut) {
                    for source in sources {
                        if source.get("kind").and_then(Value::as_str) == Some("folder") {
                            if let Some(src_obj) = source.as_object_mut() {
                                src_obj.insert(
                                    "uri".to_owned(),
                                    Value::String(format!("folder:{}", detail.item().title())),
                                );
                            }
                        }
                    }
                }
                if let Some(snap) = folder_snap {
                    let stats: Value = serde_json::from_str(&snap.stats_json)
                        .unwrap_or_else(|_| serde_json::json!({}));
                    let analysis: Value = snap
                        .analysis_json
                        .as_deref()
                        .and_then(|raw| serde_json::from_str(raw).ok())
                        .unwrap_or(Value::Null);
                    let key_files: Vec<Value> = sampled
                        .into_iter()
                        .map(|entry| {
                            serde_json::json!({
                                "relative_path": entry.relative_path,
                                "size_bytes": entry.size_bytes,
                                "format_family": entry.format_family,
                            })
                        })
                        .collect();
                    obj.insert(
                        "folder_summary".to_owned(),
                        serde_json::json!({
                            "folder_kind": snap.folder_kind.as_str(),
                            "scan_status": snap.scan_status.as_str(),
                            "total_files": snap.total_files,
                            "total_dirs": snap.total_dirs,
                            "total_bytes": snap.total_bytes,
                            "sampled_files": snap.sampled_files,
                            "stats": stats,
                            "analysis": analysis,
                            "key_files": key_files,
                        }),
                    );
                }
            }
        }
        Ok(payload)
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
        // Same implementation as the public facade, plus the optional memory
        // demand boost; the port reads only the demand projection.
        crate::rag::search_hybrid_value_with_memory(
            &self.db,
            Some(self.memory.as_ref()),
            query,
            limit,
            mode,
            filters,
        )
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

    fn list_categories(&self) -> Result<Value> {
        // The storage query already orders `count DESC, name ASC`; the mapping
        // below never re-sorts, so facade and tool order cannot drift.
        let categories: Vec<Value> = crate::core::list_categories(&self.db)?
            .into_iter()
            .map(|category| json!({"name": category.name, "count": category.count}))
            .collect();
        Ok(json!({"categories": categories}))
    }

    fn narratives_for_item(&self, item_id: &str) -> Result<Value> {
        let narratives: Vec<Value> = crate::pipeline::narratives_for_item(&self.db, item_id)?
            .into_iter()
            .map(|narrative| {
                let item_count = narrative.item_ids.len() as u64;
                let item_ids: Vec<String> = narrative
                    .item_ids
                    .into_iter()
                    .take(MAX_PORT_NARRATIVE_ITEM_IDS)
                    .collect();
                json!({
                    "id": narrative.id,
                    "title": narrative.title,
                    "purpose_key": narrative.purpose_key,
                    "purpose": narrative.purpose,
                    "summary": narrative.summary,
                    "status": narrative.status,
                    "item_count": item_count,
                    "item_ids": item_ids,
                })
            })
            .collect();
        // The raw caller string is echoed so a tool result names exactly the
        // id the model asked for; only the parsed form reaches storage.
        Ok(json!({"item_id": item_id, "narratives": narratives}))
    }

    fn relations_for_item(&self, item_id: &str) -> Result<Value> {
        let parsed = ItemId::parse(item_id, "item_id")?;
        let canonical = parsed.to_string();
        let mut rows: Vec<(f64, String, Value)> =
            crate::pipeline::relations_for_item(&self.db, item_id)?
                .into_iter()
                .map(|relation| {
                    // `relations_for_item` returns edges from either endpoint, so
                    // the "other" side is the one that is not the requested id.
                    let other_item_id = if relation.from_item_id == canonical {
                        relation.to_item_id.clone()
                    } else {
                        relation.from_item_id.clone()
                    };
                    let shared_category = match relation.evidence.get("shared_category") {
                        Some(Value::String(category)) => Value::String(category.clone()),
                        _other => Value::Null,
                    };
                    let shared_tags = match relation.evidence.get("shared_tags") {
                        Some(Value::Array(tags)) => Value::Array(
                            tags.iter()
                                .filter_map(Value::as_str)
                                .map(|tag| Value::String(tag.to_owned()))
                                .collect(),
                        ),
                        _other => Value::Array(Vec::new()),
                    };
                    let score = relation.score;
                    (
                        score,
                        other_item_id.clone(),
                        json!({
                            "relation_id": relation.id,
                            "other_item_id": other_item_id,
                            "kind": relation.kind,
                            "score": score,
                            "shared_category": shared_category,
                            "shared_tags": shared_tags,
                        }),
                    )
                })
                .collect();
        // Deterministic order: strongest edge first, ties by other item id.
        rows.sort_by(|left, right| {
            right
                .0
                .total_cmp(&left.0)
                .then_with(|| left.1.cmp(&right.1))
        });
        let relations: Vec<Value> = rows.into_iter().map(|(_, _, value)| value).collect();
        Ok(json!({"item_id": item_id, "relations": relations}))
    }

    fn semantic_entity_search(&self, query: &str, kind: &str, limit: u32) -> Result<Value> {
        crate::rag::semantic_entity_search_value(
            &self.db,
            &self.embedding_models_root,
            query,
            kind,
            limit,
        )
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
    ///
    /// Boxed because the wire is much larger than [`RunPayload::Pending`]; the
    /// table is keyed by run id and read once per polling request.
    Final(Box<AgentResultWire>),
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
    memory_write: Arc<dyn MemoryWritePort>,
    /// Concrete facade for the session-end candidate-preference hook.
    memory_service: MemoryService,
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
        embedding_models_root: PathBuf,
    ) -> Self {
        Self::build(db, chunker, secrets, memory, embedding_models_root, None)
    }

    /// Build a runtime with an explicit chat provider for tests.
    #[cfg(test)]
    pub(crate) fn with_provider(
        db: Arc<Db>,
        chunker: TextChunker,
        secrets: Arc<SecretFile>,
        memory: MemoryService,
        embedding_models_root: PathBuf,
        provider: Arc<dyn ChatProvider>,
    ) -> Self {
        Self::build(
            db,
            chunker,
            secrets,
            memory,
            embedding_models_root,
            Some(provider),
        )
    }

    fn build(
        db: Arc<Db>,
        chunker: TextChunker,
        secrets: Arc<SecretFile>,
        memory: MemoryService,
        embedding_models_root: PathBuf,
        provider: Option<Arc<dyn ChatProvider>>,
    ) -> Self {
        // The streaming completion hook needs the concrete facade (the ports
        // below only expose the agent seams); the clone is cheap and shares the
        // same database handle and data directory.
        let memory_service = memory.clone();
        let memory_write: Arc<dyn MemoryWritePort> =
            Arc::new(CoreMemoryWritePort::new(memory.clone()));
        let memory: Arc<dyn MemoryReadPort> = Arc::new(CoreMemoryPort::new(memory));
        let port = Arc::new(CoreInfoPort {
            db: Arc::clone(&db),
            chunker,
            secrets: Arc::clone(&secrets),
            embedding_models_root,
            memory: Arc::clone(&memory),
        });
        let audit = AgentAuditStore::new(Arc::clone(&db));
        Self {
            db,
            secrets,
            port,
            memory,
            memory_write,
            memory_service,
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
        // fabricated. The agent memory-write port is supplied as well; the two
        // write tools stay behind the registry's `allow_writes` and explicit
        // confirmation gates. The default policy stays read-only.
        AgentService::new(
            info,
            Some(Arc::clone(&self.memory)),
            Some(Arc::clone(&self.memory_write)),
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
    // Model context: earlier turns and the memory brief
    // ------------------------------------------------------------------

    /// The newest persisted turns of `session_id` in the engine's history shape.
    ///
    /// The persisted role `agent` becomes the provider-facing `assistant`; empty
    /// turns and failed agent turns (`status == "failed"`) are dropped because a
    /// failure carries no answer worth replaying. Every read, validation or
    /// session-not-found outcome degrades to an empty history: context injection
    /// must never fail the run it decorates.
    fn history_for(&self, session_id: &str) -> Vec<JsonMap> {
        let messages = self
            .db
            .read(|connection| {
                iw_agent::history::recent_messages(connection, session_id, HISTORY_MESSAGE_LIMIT)
            })
            .unwrap_or_default();
        messages
            .iter()
            .filter(|message| !message.content.is_empty())
            .filter(|message| {
                !(message.role == AgentMessageRole::Agent
                    && message.status.as_deref() == Some("failed"))
            })
            .map(|message| {
                let role = match message.role {
                    AgentMessageRole::User => "user",
                    AgentMessageRole::Agent => "assistant",
                };
                let mut turn = JsonMap::new();
                turn.insert("role".to_owned(), Value::String(role.to_owned()));
                turn.insert("content".to_owned(), Value::String(message.content.clone()));
                turn
            })
            .collect()
    }

    /// A bounded digest of the user's active memory entries, if any.
    ///
    /// Only `status == "active"` entries count (candidates wait for the user's
    /// confirmation), each becomes one `- [kind] title（intent）` line in the
    /// facade's order, and the whole brief is clipped to [`MEMORY_BRIEF_CHARS`]
    /// Unicode scalars. A memory read failure or an empty result is `None`, so
    /// the engine default prompt stays byte-for-byte unchanged.
    fn memory_brief(&self) -> Option<String> {
        let page = self.memory.find("", MEMORY_BRIEF_LIMIT, 0).ok()?;
        let entries = page.get("entries").and_then(Value::as_array)?;
        let lines: Vec<String> = entries
            .iter()
            .filter(|entry| entry.get("status").and_then(Value::as_str) == Some("active"))
            .filter_map(memory_brief_line)
            .collect();
        if lines.is_empty() {
            return None;
        }
        let brief: String = lines.join("\n").chars().take(MEMORY_BRIEF_CHARS).collect();
        (!brief.trim().is_empty()).then_some(brief)
    }

    /// The system prompt for one LLM run: the engine default plus the memory
    /// brief, or `None` when there is no active memory to inject.
    fn system_prompt(&self) -> Option<String> {
        let brief = self.memory_brief()?;
        Some(format!(
            "{DEFAULT_SYSTEM_PROMPT}\n{MEMORY_BRIEF_PREFIX}\n{brief}"
        ))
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
        // A caller-supplied session may already hold earlier turns; a session
        // generated for this call has none by construction. `agent_ask` still
        // never writes history, so the library stays untouched.
        let history = if session_id.is_some() {
            self.history_for(&session)
        } else {
            Vec::new()
        };
        let system_prompt = self.system_prompt();
        let payload = service.run_with_options(
            question,
            &session,
            AgentServiceOptions {
                mode,
                limit,
                confirmed_tools: confirmed_tools.clone(),
                history,
                system_prompt,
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
        confirmed_tools: &BTreeSet<String>,
    ) -> Result<AgentRunStartedWire> {
        self.start_internal(
            question,
            session_id,
            mode,
            limit,
            confirmed_tools,
            false,
            None,
        )
    }

    pub(crate) fn start_desktop(
        &self,
        question: &str,
        session_id: Option<&str>,
        mode: AgentMode,
        limit: u32,
        confirmed_tools: &BTreeSet<String>,
        search_context: Option<&AgentSearchContext>,
    ) -> Result<AgentRunStartedWire> {
        self.start_internal(
            question,
            session_id,
            mode,
            limit,
            confirmed_tools,
            true,
            search_context,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_internal(
        &self,
        question: &str,
        session_id: Option<&str>,
        mode: AgentMode,
        limit: u32,
        confirmed_tools: &BTreeSet<String>,
        desktop_presentation: bool,
        search_context: Option<&AgentSearchContext>,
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
        // Build the service for this run synchronously so a broken provider
        // configuration fails the start instead of being reported later. The
        // write grant is fixed here, exactly like `agent_ask`: a confirmed write
        // tool switches the run to the write-capable service, an empty grant
        // keeps it read-only.
        let mut built_service = self.service(write_mode_requested(confirmed_tools))?;
        let allow_widgets = search_context.is_some_and(|ctx| ctx.allow_widgets);
        if desktop_presentation {
            built_service.attach_presentation(
                Arc::new(CorePresentationPort::new(Arc::clone(&self.db))),
                allow_widgets,
            )?;
        }
        let service = Arc::new(built_service);
        // The current user turn is persisted by `start_streaming_history` below,
        // so the earlier turns are read *first*: the question being asked now
        // must not also appear inside the history.
        let history = self.history_for(&session);
        let live_hit_ids: Vec<String> = search_context
            .map(|ctx| ctx.live_hit_item_ids.iter().take(20).cloned().collect())
            .unwrap_or_default();
        let system_prompt = if desktop_presentation {
            Some(self.desktop_system_prompt(&live_hit_ids, allow_widgets))
        } else {
            self.system_prompt()
        };
        let run_id = new_run_id();
        self.prune_payloads();
        self.payloads().insert(run_id, RunPayload::Pending(mode));

        // The user turn is persisted before the worker exists. A failure here
        // returns to the caller (and the transaction left no session behind).
        let started_at = utc_now();
        if let Err(error) = start_streaming_history(&self.db, &session, &question, started_at) {
            self.payloads().remove(&run_id);
            return Err(error);
        }
        if desktop_presentation {
            let history_mode = search_context
                .and_then(|ctx| ctx.search_mode.as_deref())
                .unwrap_or("hybrid");
            let history_filters = iw_storage::search_history::SearchHistoryFilters {
                category: search_context.and_then(|ctx| ctx.category.clone()),
                tags: search_context
                    .map(|ctx| ctx.tags.clone())
                    .unwrap_or_default(),
                format: search_context.and_then(|ctx| ctx.format.clone()),
                updated_after: None,
                updated_before: None,
            };
            let result_count = u64::try_from(live_hit_ids.len()).unwrap_or(0);
            let _ = self.db.write(|tx| {
                iw_storage::search_history::upsert_agent_search(
                    tx,
                    &session,
                    &question,
                    history_mode,
                    &history_filters,
                    result_count,
                    started_at,
                )
            });
        }

        let registry = Arc::clone(&self.registry);
        let payloads = Arc::clone(&self.payloads);
        let db = Arc::clone(&self.db);
        let memory_service = self.memory_service.clone();
        let worker_session = session.clone();
        let worker_question = question.clone();
        // The worker owns the grant for the rest of the run; `context.rs` only
        // reads it, so the clone is taken once before the closure moves in.
        let confirmed_tools = confirmed_tools.clone();
        let started = self
            .registry
            .start_worker(run_id, &session, move |started_run_id| {
                let captured_presentation: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
                let event_registry = Arc::clone(&registry);
                let event_presentation = Arc::clone(&captured_presentation);
                let mut on_event = move |event: &AgentEvent| {
                    if event.event_type == iw_agent::EventType::Presentation {
                        if let Some(pres) = &event.presentation {
                            if let Ok(mut guard) = event_presentation.lock() {
                                *guard = Some(pres.clone());
                            }
                        }
                    }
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
                        confirmed_tools: confirmed_tools.clone(),
                        history,
                        system_prompt,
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
                let mut final_presentation = captured_presentation
                    .lock()
                    .ok()
                    .and_then(|guard| guard.clone());
                if desktop_presentation && final_presentation.is_none() {
                    if let Some(fallback) = build_fallback_presentation(
                        &db,
                        &worker_question,
                        &citations,
                        &live_hit_ids,
                    ) {
                        let _ = registry.append_events(
                            started_run_id,
                            &[AgentEvent::presentation(fallback.clone())],
                        );
                        final_presentation = Some(fallback);
                    }
                }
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
                    presentation: final_presentation.as_ref(),
                };
                let _ = finish_streaming_history(&db, &worker_session, &turn, utc_now());

                // T5.3b completion hook: best effort, after the turn is durable
                // and before the result is published. A failure is swallowed on
                // purpose and never changes the run result, the history or the
                // audit trail.
                let cited_item_ids: Vec<String> = citations
                    .iter()
                    .filter_map(|citation| {
                        citation
                            .get("item_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .collect();
                let turns = crate::memory::persisted_user_turns(&db, &worker_session);
                let _ = crate::memory::propose_session_preferences(
                    &memory_service,
                    &db,
                    &worker_session,
                    &cited_item_ids,
                    turns,
                );

                let typed = typed_result(&payload, &worker_session);
                let mut wire = AgentResultWire::from_payload(&payload, mode, &worker_session)
                    .unwrap_or_else(|_| AgentResultWire::failure(&worker_session, mode));
                if desktop_presentation {
                    wire.presentation = final_presentation;
                }
                {
                    let mut payloads = payloads.lock().unwrap_or_else(|poison| poison.into_inner());
                    payloads.insert(started_run_id, RunPayload::Final(Box::new(wire)));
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

    fn desktop_system_prompt(&self, live_hit_ids: &[String], allow_widgets: bool) -> String {
        let mut prompt = self
            .system_prompt()
            .unwrap_or_else(|| DEFAULT_SYSTEM_PROMPT.to_owned());
        prompt.push_str(
            "\n\nSearch-First recommendation instructions:\n\
             - The user pressed Enter from the live search page to ask for deeper synthesis and NEW recommendations.\n\
             - After retrieving evidence, call `ui_present` whenever structured visual recommendations (recommended `item_cards`, `comparison_table`, `timeline`, `gallery`, `narrative_cluster`, `relation_map`, `metric_strip`, `followup_queries`) improve clarity.\n\
             - Only reference real item ids returned by tools; never invent ids or request secret plaintext.",
        );
        if allow_widgets {
            prompt.push_str(
                "\n- When standard blocks are not expressive enough (e.g. interactive charts, visual diagrams or custom calculators), you may call `ui_render_widget` with self-contained offline HTML/CSS/SVG/JS scoped only to verified `item_ids`.",
            );
        }
        if !live_hit_ids.is_empty() {
            let parsed: Vec<ItemId> = live_hit_ids
                .iter()
                .filter_map(|raw| ItemId::parse(raw, "item_id").ok())
                .take(12)
                .collect();
            if let Ok(items) = self
                .db
                .read(|conn| repositories::items_by_ids(conn, &parsed, false))
            {
                if !items.is_empty() {
                    prompt.push_str(
                        "\n\nItems already shown in the user's live search results (context only; prioritise discovering complementary items, relations or narratives rather than merely repeating these):",
                    );
                    for item in items {
                        let cat = item.category().unwrap_or("未分类");
                        let title: String = item.title().chars().take(80).collect();
                        prompt.push_str(&format!("\n- [{}] {} ({})", item.id(), title, cat));
                    }
                }
            }
        }
        prompt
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
                Some(RunPayload::Final(wire)) => Some(*wire),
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
        self.propose_session_preferences_best_effort(
            wire.session_id.as_str(),
            &wire
                .citations
                .iter()
                .map(|citation| citation.item_id.clone())
                .collect::<Vec<_>>(),
        );
        Ok(wire)
    }

    /// T5.3b hook: propose session-end candidate preferences after a successful
    /// answer.
    ///
    /// Best effort by contract: every error is swallowed, no behaviour event is
    /// written and the agent payload is never touched. The turn count is the
    /// persisted user-turn count of the session (an `agent_ask` session that
    /// never streamed has none, so the memory layer reports
    /// `insufficient_turns`).
    fn propose_session_preferences_best_effort(&self, session_id: &str, cited_item_ids: &[String]) {
        let turns = crate::memory::persisted_user_turns(self.db(), session_id);
        let _ = self.memory_propose_session_preferences(session_id, cited_item_ids, turns);
    }

    /// Validate synchronously, persist the user turn and start a background run.
    ///
    /// Returns `{"run_id": "run-<uuid>", "session_id": "..."}` immediately.
    /// Generated session ids are `agent-<uuid>`; a supplied id must already
    /// match the persisted history shape. The run is created read-only: this
    /// facade always passes an empty write grant, so no caller of the public
    /// API can enable write tools through it.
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
            &self.agent_start_wire(question, session_id, mode, limit, &BTreeSet::new())?,
        )
    }

    /// The typed receipt behind [`IwCore::agent_start`].
    ///
    /// `confirmed_tools` is the per-run write grant: confirming one of the write
    /// tools builds the write-capable service for this run (the provider is still
    /// resolved synchronously, so a broken configuration fails the start).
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
        confirmed_tools: &BTreeSet<String>,
    ) -> Result<AgentRunStartedWire> {
        let started =
            self.agent_runtime()
                .start(question, session_id, mode, limit, confirmed_tools)?;
        // One top-level `ask` event for the streaming entry point, recorded
        // after the run and its user turn were accepted.
        self.record_ask_event(question, &SearchFilters::none(), session_id);
        Ok(started)
    }

    pub(crate) fn agent_start_desktop_wire(
        &self,
        question: &str,
        session_id: Option<&str>,
        mode: AgentMode,
        limit: u32,
        confirmed_tools: &BTreeSet<String>,
        search_context: Option<&AgentSearchContext>,
    ) -> Result<AgentRunStartedWire> {
        let started = self.agent_runtime().start_desktop(
            question,
            session_id,
            mode,
            limit,
            confirmed_tools,
            search_context,
        )?;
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

/// One memory-brief line: `- [kind] title（intent）`, without the optional parts
/// when the entry has no intent. An entry with no title contributes nothing.
fn memory_brief_line(entry: &Value) -> Option<String> {
    let title = entry.get("title").and_then(Value::as_str)?.trim();
    if title.is_empty() {
        return None;
    }
    let kind = entry
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let intent = entry
        .get("intent")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let mut line = String::from("- ");
    if !kind.is_empty() {
        line.push('[');
        line.push_str(kind);
        line.push_str("] ");
    }
    line.push_str(title);
    if !intent.is_empty() {
        line.push('（');
        line.push_str(intent);
        line.push('）');
    }
    Some(line)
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
    // A private item may never be widened to remote-model processing. The check
    // runs inside the revision-guarded patch, i.e. after the optimistic
    // concurrency read and before `update_item` writes anything, so a rejected
    // widening leaves the revision, the document/index and the job ledger
    // untouched. `security_level` itself stays immutable here.
    if patch.cloud_policy == Some(CloudPolicy::CloudAllowed) {
        crate::core::ensure_private_stays_local(
            current.security_level(),
            CloudPolicy::CloudAllowed,
        )?;
    }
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
    use iw_pipeline::ItemRelation;
    use iw_rag::{ChatReply, ToolCall};
    use iw_testkit::TempDataDir;
    use serde_json::json;

    use super::*;
    use crate::dto::AgentStartInput;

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

    /// Wait for one run started through the public `IwCore` facade.
    fn wait_for_public_done(core: &IwCore, run_id: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut cursor = 0;
        loop {
            let page = core.agent_events(run_id, cursor).expect("public run page");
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
            .start(
                "Question",
                Some("session-stream"),
                AgentMode::Llm,
                8,
                &BTreeSet::new(),
            )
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
            .start(
                "Question",
                Some("session-cancel"),
                AgentMode::Llm,
                8,
                &BTreeSet::new(),
            )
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
            .start(
                "Question",
                Some("session-shutdown"),
                AgentMode::Llm,
                8,
                &BTreeSet::new(),
            )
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
                &BTreeSet::new(),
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
        // A plain capture defaults to cloud-allowed processing; only `private`
        // items are pinned to `local_only`.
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

    #[test]
    fn info_port_keeps_private_items_local_only() {
        let fixture = fixture();
        let runtime = fixture
            .core
            .agent_with_provider_for_tests(Arc::new(ScriptedChatProvider::new(Vec::new())));

        // The privacy invariant is independent of the cloud default: an explicit
        // `private` capture still reads back as `private` + `local_only`.
        let private = fixture
            .core
            .capture_text(CaptureTextInput {
                text: "私有端口正文，不能被云端处理。".to_owned(),
                title: Some("私有端口标题".to_owned()),
                security_level: Some(iw_domain::enums::SecurityLevel::Private),
                item_type: None,
                source_app: None,
                metadata: None,
                cloud_policy: None,
            })
            .expect("capture the private note");
        let detail = runtime
            .port
            .get_item(&private.item.id)
            .expect("private detail");
        assert_eq!(detail["security_level"], "private");
        assert_eq!(detail["cloud_policy"], "local_only");

        // An explicit `local_only` on an ordinary item is preserved as well.
        let local_only = fixture
            .core
            .capture_text(CaptureTextInput {
                text: "普通条目的本地优先正文。".to_owned(),
                title: Some("本地优先标题".to_owned()),
                security_level: None,
                item_type: None,
                source_app: None,
                metadata: None,
                cloud_policy: Some(iw_domain::enums::CloudPolicy::LocalOnly),
            })
            .expect("capture the local-only note");
        let detail = runtime
            .port
            .get_item(&local_only.item.id)
            .expect("local-only detail");
        assert_eq!(detail["security_level"], "normal");
        assert_eq!(detail["cloud_policy"], "local_only");
    }

    // ------------------------------------------------------------------
    // Memory-driven retrieval wiring (T5.3a)
    // ------------------------------------------------------------------

    /// Fake read seam for the retrieval boost: records demand reads and answers
    /// with the injected payload. `find`/`read` keep empty defaults so the test
    /// proves the boost never substitutes another memory implementation.
    struct FakeDemandMemory {
        demands: Mutex<Result<Value>>,
        calls: Mutex<Vec<(Vec<u32>, u32)>>,
    }

    impl FakeDemandMemory {
        fn new(payload: Value) -> Self {
            Self {
                demands: Mutex::new(Ok(payload)),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn failing(error: IwError) -> Self {
            Self {
                demands: Mutex::new(Err(error)),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<(Vec<u32>, u32)> {
            self.calls.lock().expect("demand calls").clone()
        }
    }

    impl MemoryReadPort for FakeDemandMemory {
        fn find(&self, _query: &str, _limit: u32, _offset: u32) -> Result<Value> {
            Ok(json!({"entries": [], "count": 0}))
        }

        fn read(&self, _reference: &str) -> Result<Value> {
            Ok(json!({"current": false}))
        }

        fn demands(&self, windows: &[u32], limit: u32) -> Result<Value> {
            self.calls
                .lock()
                .expect("demand calls")
                .push((windows.to_vec(), limit));
            self.demands.lock().expect("demand result").clone()
        }
    }

    fn demand_payload(item_id: &str, score: f64) -> Value {
        json!({"demands": [{
            "entry_id": "entry-1",
            "kind": "demand",
            "status": "active",
            "subject": [{"type": "item", "value": item_id}],
            "windows": [{"window_days": 7, "decayed_score": score}],
        }]})
    }

    fn port_with_memory(fixture: &Fixture, memory: Arc<FakeDemandMemory>) -> CoreInfoPort {
        CoreInfoPort {
            db: fixture.core.db_handle(),
            chunker: *fixture.core.chunker(),
            secrets: Arc::new(SecretFile::new(fixture._dir.join("secrets.json"))),
            embedding_models_root: fixture
                .core
                .data_dir()
                .join("models")
                .join(crate::embedding_models::EMBEDDING_MODEL_SUBDIR),
            memory,
        }
    }

    fn weakest_item(payload: &Value) -> String {
        payload["hits"]
            .as_array()
            .expect("hits")
            .last()
            .expect("at least one hit")["item_id"]
            .as_str()
            .expect("item id")
            .to_owned()
    }

    #[test]
    fn info_port_search_hybrid_applies_the_memory_demand_boost() {
        let fixture = fixture();
        let core = &fixture.core;
        capture_note(core, "budget alpha");
        capture_note(core, "budget beta");
        core.update_rag_settings(&json!({
            "memory_demand_boost": 1.0,
            "memory_demand_limit": 4
        }))
        .expect("enable the demand boost");
        let filters = SearchFilters::none();
        let baseline = crate::rag::search_hybrid_value(
            &core.db_handle(),
            "budget",
            10,
            SearchMode::Fts,
            &filters,
        )
        .expect("baseline search");
        assert_eq!(baseline["count"], 2, "both notes must be retrievable");
        let target = weakest_item(&baseline);

        // An active demand on the weaker hit lifts it to the top, exactly like
        // the facade path; only the score changes.
        let memory = Arc::new(FakeDemandMemory::new(demand_payload(&target, 3.0)));
        let port = port_with_memory(&fixture, Arc::clone(&memory));
        let boosted = InfoPort::search_hybrid(&port, "budget", 10, SearchMode::Fts, &filters)
            .expect("agent InfoPort search");
        assert_eq!(boosted["hits"][0]["item_id"], json!(target));
        assert_eq!(memory.calls(), vec![(Vec::new(), 4)]);
        let plain_hit = baseline["hits"]
            .as_array()
            .expect("hits")
            .iter()
            .find(|hit| hit["item_id"] == json!(target))
            .expect("the target hit");
        let plain_score = plain_hit["score"].as_f64().expect("score");
        let boosted_score = boosted["hits"][0]["score"].as_f64().expect("score");
        assert_eq!(boosted_score, plain_score * 2.0);
        assert_eq!(boosted["degraded"], baseline["degraded"]);
        assert_eq!(boosted["degraded_reason"], baseline["degraded_reason"]);
        assert_eq!(boosted["vector"], baseline["vector"]);
        assert_eq!(boosted["channels"], baseline["channels"]);

        // A failed demand read is swallowed by the port path as well.
        let failing = Arc::new(FakeDemandMemory::failing(IwError::new(
            ErrorCode::MemoryInvalidQuery,
            "memory unavailable",
        )));
        let port = port_with_memory(&fixture, failing);
        let degraded = InfoPort::search_hybrid(&port, "budget", 10, SearchMode::Fts, &filters)
            .expect("the InfoPort must not fail on a memory error");
        assert_eq!(degraded, baseline);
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

    // ------------------------------------------------------------------
    // Agent memory writes (T5.2)
    // ------------------------------------------------------------------

    #[test]
    fn agent_memory_writes_are_candidates_until_confirmed() {
        let fixture = fixture();
        let title = "回答语言";
        let content = "用户偏好用中文回答";
        let upsert_arguments =
            json!({"kind": "preference", "title": title, "content": content, "intent": "organize"});

        // 1. The two write tools are registered so the model can propose them,
        //    but a read-only policy still denies the write before the port.
        let denied_runtime =
            fixture
                .core
                .agent_with_provider_for_tests(Arc::new(ScriptedChatProvider::new(vec![
                    tool_reply("memory_upsert", upsert_arguments.clone()),
                    text_reply("未确认"),
                ])));
        let denied = wire_value(
            &denied_runtime
                .ask(
                    "记住我的语言偏好",
                    Some("session-memory-write-deny"),
                    AgentMode::Llm,
                    8,
                    &BTreeSet::new(),
                )
                .expect("denied ask"),
        );
        let trace = denied["tool_trace"].as_array().expect("trace");
        assert_eq!(trace.len(), 1);
        assert_eq!(trace[0]["name"], "memory_upsert");
        assert_eq!(trace[0]["ok"], false);
        assert_eq!(trace[0]["error_code"], "write_not_allowed");
        assert_eq!(
            fixture
                .core
                .memory_find(&json!({"query": title}))
                .expect("find")["count"],
            0
        );
        let rows = audit_rows(&fixture.core, "session-memory-write-deny");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["outcome"], "denied");
        assert_eq!(rows[0]["error_code"], "write_not_allowed");
        let rendered = rows[0].to_string();
        assert!(!rendered.contains(title), "{rendered}");
        assert!(!rendered.contains(content), "{rendered}");

        // 2. Confirming the write tool enables the write service, so the upsert
        //    runs as an agent candidate entry.
        let created_runtime =
            fixture
                .core
                .agent_with_provider_for_tests(Arc::new(ScriptedChatProvider::new(vec![
                    tool_reply("memory_upsert", upsert_arguments),
                    text_reply("已记下"),
                ])));
        let created = wire_value(
            &created_runtime
                .ask(
                    "记住我的语言偏好",
                    Some("session-memory-write-ok"),
                    AgentMode::Llm,
                    8,
                    &BTreeSet::from(["memory_upsert".to_owned()]),
                )
                .expect("confirmed ask"),
        );
        let trace = created["tool_trace"].as_array().expect("trace");
        assert_eq!(trace.len(), 1);
        assert_eq!(trace[0]["name"], "memory_upsert");
        assert_eq!(trace[0]["ok"], true);
        assert_eq!(trace[0]["confirmed"], true);
        assert_eq!(trace[0]["risk"], "high_write");

        let found = fixture
            .core
            .memory_find(&json!({"query": title}))
            .expect("find the agent entry");
        assert_eq!(found["count"], 1);
        assert_eq!(found["entries"][0]["origin"], "agent");
        assert_eq!(found["entries"][0]["status"], "candidate");
        assert_eq!(found["entries"][0]["security_level"], "normal");
        assert_eq!(found["entries"][0]["cloud_policy"], "local_only");
        let entry_id = found["entries"][0]["entry_id"]
            .as_str()
            .expect("entry id")
            .to_owned();

        // 3. The audit row keeps the whitelist only: never the title or the
        //    remembered body, in any column.
        let rows = audit_rows(&fixture.core, "session-memory-write-ok");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["outcome"], "ok");
        assert_eq!(rows[0]["confirmed"], true);
        assert_eq!(
            rows[0]["arguments"],
            json!({"kind": "preference", "intent": "organize"})
        );
        let rendered = rows[0].to_string();
        assert!(!rendered.contains(title), "{rendered}");
        assert!(!rendered.contains(content), "{rendered}");
        let audit_page =
            serde_json::to_string(&fixture.core.agent_audit(None, 50).expect("full audit page"))
                .expect("audit json");
        assert!(!audit_page.contains(title), "{audit_page}");
        assert!(!audit_page.contains(content), "{audit_page}");

        // 4. Before the user confirms, the candidate reaches neither the model
        //    brief nor the automatic context.
        let probe_runtime = fixture
            .core
            .agent_with_provider_for_tests(Arc::new(ScriptedChatProvider::new(Vec::new())));
        assert!(
            probe_runtime.system_prompt().is_none(),
            "a candidate agent entry must not be briefed"
        );
        let context = fixture
            .core
            .memory_context(None, None, "local", None, None)
            .expect("context");
        assert_eq!(context["entries"], json!([]));

        // 5. The agent may confirm (never reject or unpin). Confirming makes the
        //    entry active, so it now enters the brief and the context.
        assert_eq!(
            fixture
                .core
                .memory_agent_feedback(&entry_id, "reject", 1)
                .expect_err("agents cannot reject")
                .code(),
            ErrorCode::MemoryInvalidQuery
        );
        assert_eq!(
            fixture
                .core
                .memory_agent_feedback(&entry_id, "unpin", 1)
                .expect_err("agents cannot unpin")
                .code(),
            ErrorCode::MemoryInvalidQuery
        );
        let confirmed = fixture
            .core
            .memory_agent_feedback(&entry_id, "confirm", 1)
            .expect("confirm the agent entry");
        assert_eq!(confirmed["status"], "active");
        assert_eq!(confirmed["origin"], "agent");
        let brief = probe_runtime
            .system_prompt()
            .expect("briefed system prompt");
        assert!(brief.contains(title), "{brief}");
        assert!(!brief.contains(content), "{brief}");
        let context = fixture
            .core
            .memory_context(None, None, "local", None, None)
            .expect("context after confirm");
        let entries = context["entries"].as_array().expect("context entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["entry_id"], entry_id.as_str());
        assert_eq!(entries[0]["user_confirmed"], true);

        // 6. The second write tool (feedback) runs end to end with its own
        //    confirmation and audits only the whitelisted arguments.
        let pin_runtime =
            fixture
                .core
                .agent_with_provider_for_tests(Arc::new(ScriptedChatProvider::new(vec![
                    tool_reply(
                        "memory_feedback",
                        json!({"entry_id": entry_id, "action": "pin", "expected_revision": 2}),
                    ),
                    text_reply("已置顶"),
                ])));
        let pinned = wire_value(
            &pin_runtime
                .ask(
                    "置顶这条记忆",
                    Some("session-memory-feedback-ok"),
                    AgentMode::Llm,
                    8,
                    &BTreeSet::from(["memory_feedback".to_owned()]),
                )
                .expect("feedback ask"),
        );
        let trace = pinned["tool_trace"].as_array().expect("trace");
        assert_eq!(trace[0]["name"], "memory_feedback");
        assert_eq!(trace[0]["ok"], true);
        let rows = audit_rows(&fixture.core, "session-memory-feedback-ok");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]["arguments"],
            json!({"entry_id": entry_id, "action": "pin", "expected_revision": 2})
        );
        let rendered = rows[0].to_string();
        assert!(!rendered.contains(title), "{rendered}");
        assert!(!rendered.contains(content), "{rendered}");
    }

    #[test]
    fn streaming_runs_follow_the_confirmed_write_grant() {
        let fixture = fixture();
        let title = "流式记忆";
        let content = "流式运行写入的偏好";
        let upsert_arguments = json!({"kind": "preference", "title": title, "content": content});

        // 1. Without a grant the streaming run stays read-only: the write attempt
        //    is denied and audited, and no entry is created.
        let denied_runtime =
            fixture
                .core
                .agent_with_provider_for_tests(Arc::new(ScriptedChatProvider::new(vec![
                    tool_reply("memory_upsert", upsert_arguments.clone()),
                    text_reply("未确认"),
                ])));
        let started = denied_runtime
            .start(
                "记住这条",
                Some("session-stream-memory-deny"),
                AgentMode::Llm,
                8,
                &BTreeSet::new(),
            )
            .expect("start the read-only run");
        let denied = wait_for_done(&denied_runtime, &started.run_id, 0);
        let trace = denied["tool_trace"].as_array().expect("trace");
        assert_eq!(trace.len(), 1);
        assert_eq!(trace[0]["name"], "memory_upsert");
        assert_eq!(trace[0]["ok"], false);
        assert_eq!(trace[0]["error_code"], "write_not_allowed");
        assert_eq!(
            fixture
                .core
                .memory_find(&json!({"query": title}))
                .expect("find after the denied run")["count"],
            0
        );

        // 2. Confirming the write tool switches this streaming run to the
        //    write-capable service: the upsert lands as an agent candidate.
        let created_runtime =
            fixture
                .core
                .agent_with_provider_for_tests(Arc::new(ScriptedChatProvider::new(vec![
                    tool_reply("memory_upsert", upsert_arguments),
                    text_reply("已记下"),
                ])));
        let started = created_runtime
            .start(
                "记住这条",
                Some("session-stream-memory-ok"),
                AgentMode::Llm,
                8,
                &BTreeSet::from(["memory_upsert".to_owned()]),
            )
            .expect("start the confirmed run");
        let created = wait_for_done(&created_runtime, &started.run_id, 0);
        let trace = created["tool_trace"].as_array().expect("trace");
        assert_eq!(trace.len(), 1);
        assert_eq!(trace[0]["name"], "memory_upsert");
        assert_eq!(trace[0]["ok"], true);
        assert_eq!(trace[0]["confirmed"], true);

        let found = fixture
            .core
            .memory_find(&json!({"query": title}))
            .expect("find the agent entry");
        assert_eq!(found["count"], 1);
        assert_eq!(found["entries"][0]["origin"], "agent");
        assert_eq!(found["entries"][0]["status"], "candidate");

        // 3. The public facade keeps its four-argument signature and its
        //    read-only grant: a deterministic run only calls the read tool.
        let receipt = fixture
            .core
            .agent_start("项目预算", None, AgentMode::Deterministic, 8)
            .expect("the public start keeps its signature");
        let run_id = receipt["run_id"].as_str().expect("run id").to_owned();
        let result = wait_for_public_done(&fixture.core, &run_id);
        let trace = result["tool_trace"].as_array().expect("trace");
        assert!(
            trace
                .iter()
                .all(|call| call["risk"] == "read" && call["confirmed"] == false),
            "the public start never grants a write tool: {trace:?}"
        );

        // 4. An unknown tool name is still rejected before anything is written.
        let error = fixture
            .core
            .desktop_agent_start(&AgentStartInput {
                question: "记住这条".to_owned(),
                session_id: Some("session-stream-memory-bad".to_owned()),
                mode: None,
                limit: None,
                confirmed_tools: Some(vec!["bogus".to_owned()]),
                search_context: None,
            })
            .expect_err("an unknown write tool is rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "confirmed_tools");
    }

    #[test]
    fn every_write_tool_enables_the_write_mode() {
        for name in [
            "info_capture",
            "info_update",
            "memory_upsert",
            "memory_feedback",
        ] {
            assert!(
                write_mode_requested(&BTreeSet::from([name.to_owned()])),
                "{name} must enable writes"
            );
        }
        for name in ["info_search", "info_ask", "memory_find", "memory_read"] {
            assert!(
                !write_mode_requested(&BTreeSet::from([name.to_owned()])),
                "{name} must never enable writes"
            );
        }
    }

    // ------------------------------------------------------------------
    // Semantic-layer ports: categories, narratives, relations, entities
    // ------------------------------------------------------------------

    fn capture_note(core: &IwCore, title: &str) -> String {
        core.capture_text(CaptureTextInput {
            text: format!("{title} 的正文内容。"),
            title: Some(title.to_owned()),
            security_level: None,
            item_type: None,
            source_app: None,
            metadata: None,
            cloud_policy: None,
        })
        .expect("capture the note")
        .item
        .id
    }

    fn metadata_patch(category: &str, tags: &[&str]) -> JsonMap {
        let mut patch = JsonMap::new();
        patch.insert("category".to_owned(), Value::String(category.to_owned()));
        patch.insert(
            "tags".to_owned(),
            Value::Array(
                tags.iter()
                    .map(|tag| Value::String((*tag).to_owned()))
                    .collect(),
            ),
        );
        patch
    }

    fn evidence(shared_category: Option<&str>, shared_tags: &[&str]) -> JsonMap {
        let mut evidence = JsonMap::new();
        evidence.insert(
            "shared_category".to_owned(),
            shared_category.map_or(Value::Null, |value| Value::String(value.to_owned())),
        );
        evidence.insert(
            "shared_tags".to_owned(),
            Value::Array(
                shared_tags
                    .iter()
                    .map(|tag| Value::String((*tag).to_owned()))
                    .collect(),
            ),
        );
        evidence
    }

    fn insert_relation(
        core: &IwCore,
        id: &str,
        from: &str,
        to: &str,
        score: f64,
        evidence: JsonMap,
    ) {
        let now = utc_now();
        let relation = ItemRelation {
            id: id.to_owned(),
            from_item_id: from.to_owned(),
            to_item_id: to.to_owned(),
            kind: "related_to".to_owned(),
            origin: "pipeline".to_owned(),
            score,
            evidence,
            source_revision: 1,
            created_at: now,
            updated_at: now,
        };
        core.db()
            .write(|transaction| iw_pipeline::store::insert_relation(transaction, &relation))
            .expect("insert the relation");
    }

    #[test]
    fn semantic_ports_return_tool_ready_json() {
        let fixture = fixture();
        let core = &fixture.core;
        let first = capture_note(core, "预算复盘甲");
        let second = capture_note(core, "预算复盘乙");
        let third = capture_note(core, "周会记录丙");
        let runtime =
            core.agent_with_provider_for_tests(Arc::new(ScriptedChatProvider::new(Vec::new())));

        // Categories come from the real metadata-update use case so the order
        // (`count DESC, name ASC`) is deterministic.
        runtime
            .port
            .update_item(&first, 1, &metadata_patch("finance", &["budget"]))
            .expect("categorize the first item");
        runtime
            .port
            .update_item(&second, 1, &metadata_patch("finance", &["budget"]))
            .expect("categorize the second item");
        runtime
            .port
            .update_item(&third, 1, &metadata_patch("work", &[]))
            .expect("categorize the third item");

        let facade_categories = core.desktop_list_categories().expect("facade categories");
        assert_eq!(
            facade_categories
                .iter()
                .map(|category| (category.name.as_str(), category.count))
                .collect::<Vec<(&str, u64)>>(),
            vec![("finance", 2), ("work", 1)]
        );
        let categories = runtime.port.list_categories().expect("port categories");
        assert_eq!(
            categories,
            json!({
                "categories": [
                    {"name": "finance", "count": 2},
                    {"name": "work", "count": 1},
                ],
            })
        );

        // A narrative with more members than the payload keeps: `item_count`
        // reports the total, `item_ids` is truncated to the first twelve.
        let members: Vec<String> = (0..13)
            .map(|index| capture_note(core, &format!("叙事成员{index:02}")))
            .collect();
        let narrative_id = "44444444-4444-4444-8444-444444444444";
        let now = utc_now();
        let narrative = iw_pipeline::Narrative {
            id: narrative_id.to_owned(),
            title: "项目预算复盘".to_owned(),
            purpose_key: "project".to_owned(),
            purpose: "项目复盘".to_owned(),
            summary: "控制成本与预算".to_owned(),
            status: "active".to_owned(),
            origin: "agent".to_owned(),
            algorithm_version: 1,
            revision: 1,
            item_ids: members.clone(),
            created_at: now,
            updated_at: now,
        };
        core.db()
            .write(|transaction| iw_pipeline::store::insert_narrative(transaction, &narrative))
            .expect("insert the narrative");

        let narratives = runtime
            .port
            .narratives_for_item(&members[0])
            .expect("narratives for the member");
        assert_eq!(narratives["item_id"], members[0]);
        let rows = narratives["narratives"].as_array().expect("narratives");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], narrative_id);
        assert_eq!(rows[0]["title"], "项目预算复盘");
        assert_eq!(rows[0]["purpose_key"], "project");
        assert_eq!(rows[0]["purpose"], "项目复盘");
        assert_eq!(rows[0]["summary"], "控制成本与预算");
        assert_eq!(rows[0]["status"], "active");
        assert_eq!(rows[0]["item_count"], 13, "the total membership is kept");
        let mut expected_ids = members.clone();
        expected_ids.sort();
        assert_eq!(
            rows[0]["item_ids"],
            json!(expected_ids[..12].to_vec()),
            "only the first twelve member ids are exposed"
        );

        let unknown = ItemId::new_v7().to_string();
        let empty = runtime
            .port
            .narratives_for_item(&unknown)
            .expect("an unknown item has no narratives");
        assert_eq!(empty["item_id"], unknown);
        assert!(empty["narratives"].as_array().is_some_and(Vec::is_empty));
        let malformed = runtime
            .port
            .narratives_for_item("not-an-id")
            .expect_err("malformed item id");
        assert_eq!(malformed.code(), ErrorCode::ValidationError);
        assert_eq!(malformed.details()["field"], "item_id");

        // Relations are ordered by score DESC and then by other item id.
        insert_relation(
            core,
            &ItemId::new_v7().to_string(),
            &first,
            &second,
            0.5,
            evidence(Some("finance"), &["budget"]),
        );
        insert_relation(
            core,
            &ItemId::new_v7().to_string(),
            &first,
            &third,
            0.9,
            evidence(Some("finance"), &["budget"]),
        );
        insert_relation(
            core,
            &ItemId::new_v7().to_string(),
            &first,
            &members[0],
            0.5,
            evidence(None, &[]),
        );

        let relations = runtime
            .port
            .relations_for_item(&first)
            .expect("relations for the first item");
        assert_eq!(relations["item_id"], first);
        let rows = relations["relations"].as_array().expect("relations");
        assert_eq!(rows.len(), 3);
        let mut expected: Vec<(f64, &str)> = vec![
            (0.5, second.as_str()),
            (0.9, third.as_str()),
            (0.5, members[0].as_str()),
        ];
        expected
            .sort_by(|left, right| right.0.total_cmp(&left.0).then_with(|| left.1.cmp(right.1)));
        let observed: Vec<(f64, &str)> = rows
            .iter()
            .map(|row| {
                (
                    row["score"].as_f64().expect("score"),
                    row["other_item_id"].as_str().expect("other item"),
                )
            })
            .collect();
        assert_eq!(observed, expected);
        assert_eq!(rows[0]["kind"], "related_to");
        assert_eq!(rows[0]["shared_category"], "finance");
        assert_eq!(rows[0]["shared_tags"], json!(["budget"]));
        let last = &rows[2];
        assert!(last["shared_category"].is_null());
        assert_eq!(last["shared_tags"], json!([]));

        // The edge is symmetric: reading the other endpoint names `first`.
        let reverse = runtime
            .port
            .relations_for_item(&second)
            .expect("relations for the second item");
        assert_eq!(reverse["relations"][0]["other_item_id"], first);

        let empty = runtime
            .port
            .relations_for_item(&unknown)
            .expect("an unknown item has no relations");
        assert!(empty["relations"].as_array().is_some_and(Vec::is_empty));
        let malformed = runtime
            .port
            .relations_for_item("not-an-id")
            .expect_err("malformed item id");
        assert_eq!(malformed.code(), ErrorCode::ValidationError);
        assert_eq!(malformed.details()["field"], "item_id");

        // Entity search shares the facade payload byte for byte.
        let embedder = iw_rag::build_embedding_provider(&iw_rag::EmbeddingSettings::default())
            .expect("offline embedder");
        iw_storage::entity_vectors::index_entities(
            &core.db_handle(),
            embedder.as_ref(),
            &[
                iw_storage::entity_vectors::EntityEntry {
                    kind: iw_storage::entity_vectors::EntityKind::Category,
                    key: "finance".to_owned(),
                    text: "finance".to_owned(),
                },
                iw_storage::entity_vectors::EntityEntry {
                    kind: iw_storage::entity_vectors::EntityKind::Tag,
                    key: "budget".to_owned(),
                    text: "budget".to_owned(),
                },
                iw_storage::entity_vectors::EntityEntry {
                    kind: iw_storage::entity_vectors::EntityKind::Narrative,
                    key: narrative_id.to_owned(),
                    text: "项目预算复盘\n控制成本与预算".to_owned(),
                },
            ],
        )
        .expect("index entity vectors");

        let port_entity = runtime
            .port
            .semantic_entity_search("finance", "category", 10)
            .expect("port entity search");
        let facade_entity = core
            .semantic_entity_search("finance", "category", 10)
            .expect("facade entity search");
        assert_eq!(port_entity, facade_entity);
        assert_eq!(port_entity["kind"], "category");
        assert_eq!(port_entity["provider_id"], "local_hashing");
        assert_eq!(port_entity["total"], 1);
        assert_eq!(port_entity["hits"][0]["key"], "finance");
        assert_eq!(port_entity["hits"][0]["item_count"], 2);

        let narrative_hits = runtime
            .port
            .semantic_entity_search("项目预算", "narrative", 5)
            .expect("narrative entity search");
        assert_eq!(narrative_hits["hits"][0]["key"], narrative_id);
        assert_eq!(narrative_hits["hits"][0]["item_count"], 13);

        let bad_kind = runtime
            .port
            .semantic_entity_search("finance", "item", 10)
            .expect_err("unknown entity kind");
        assert_eq!(bad_kind.code(), ErrorCode::ValidationError);
        assert_eq!(bad_kind.details()["field"], "kind");

        // Reading never queues or runs work: every capture/update job is still
        // pending, none of them succeeded.
        let jobs = core.list_jobs(None, None, 200, 0).expect("jobs");
        let jobs = jobs["jobs"].as_array().expect("job rows");
        assert!(!jobs.is_empty());
        assert!(
            jobs.iter().all(|job| job["status"] != "succeeded"),
            "a read-only port must never run the pipeline"
        );
    }

    // ------------------------------------------------------------------
    // Model context: brief shape, bounds and history mapping
    // ------------------------------------------------------------------

    #[test]
    fn memory_brief_lines_keep_the_fixed_shape() {
        let with_intent = json!({
            "kind": "preference",
            "title": "回答语言",
            "status": "active",
            "intent": "retrieve",
        });
        assert_eq!(
            memory_brief_line(&with_intent).as_deref(),
            Some("- [preference] 回答语言（retrieve）")
        );
        let without_intent = json!({
            "kind": "note",
            "title": "预算",
            "status": "active",
            "intent": Value::Null,
        });
        assert_eq!(
            memory_brief_line(&without_intent).as_deref(),
            Some("- [note] 预算")
        );
        assert!(memory_brief_line(&json!({"kind": "note", "title": "   "})).is_none());
    }

    #[test]
    fn memory_brief_only_keeps_active_entries_and_stays_bounded() {
        let fixture = fixture();
        let runtime = fixture
            .core
            .agent_with_provider_for_tests(Arc::new(ScriptedChatProvider::new(Vec::new())));
        assert!(runtime.memory_brief().is_none());
        assert!(runtime.system_prompt().is_none());

        // A candidate preference is not confirmed yet, so it never reaches the
        // model context and the default prompt stays untouched.
        fixture
            .core
            .memory_upsert(
                "preference",
                "候选偏好",
                "candidate",
                None,
                None,
                None,
                None,
            )
            .expect("create a candidate");
        assert!(runtime.memory_brief().is_none());

        // Five active notes with long titles overflow the 500-character budget.
        for index in 0..MEMORY_BRIEF_LIMIT {
            let title = format!("记忆{index:02}{}", "长".repeat(120));
            fixture
                .core
                .memory_upsert("note", &title, "body", None, None, None, None)
                .expect("create an active note");
        }
        let brief = runtime.memory_brief().expect("active memory is briefed");
        assert!(brief.chars().count() <= MEMORY_BRIEF_CHARS, "{brief}");
        assert!(brief.starts_with("- [note] "), "{brief}");
        let prompt = runtime.system_prompt().expect("prompt");
        assert!(prompt.starts_with(DEFAULT_SYSTEM_PROMPT));
        assert!(prompt.contains(MEMORY_BRIEF_PREFIX));
        assert!(prompt.ends_with(&brief));
    }

    #[test]
    fn history_for_maps_roles_and_drops_unusable_turns() {
        let dir = TempDataDir::new();
        let core = IwCore::open(Some(dir.path())).expect("open the core");
        let runtime =
            core.agent_with_provider_for_tests(Arc::new(ScriptedChatProvider::new(Vec::new())));
        assert!(runtime.history_for("agent-empty").is_empty());
        assert!(
            runtime.history_for("bad id").is_empty(),
            "an invalid session id degrades to empty history"
        );

        let now = utc_now();
        start_streaming_history(&runtime.db, "agent-history", "第一个问题", now)
            .expect("persist the user turn");
        runtime
            .db
            .write(|transaction| {
                iw_agent::append_message(
                    transaction,
                    "agent-history",
                    AgentMessageRole::Agent,
                    "第一个回答",
                    &iw_agent::AgentMessageFields::new().with_status("answered"),
                    now,
                )?;
                iw_agent::append_message(
                    transaction,
                    "agent-history",
                    AgentMessageRole::Agent,
                    "",
                    &iw_agent::AgentMessageFields::new().with_status("answered"),
                    now,
                )?;
                iw_agent::append_message(
                    transaction,
                    "agent-history",
                    AgentMessageRole::Agent,
                    "失败的回答",
                    &iw_agent::AgentMessageFields::new().with_status("failed"),
                    now,
                )?;
                Ok(())
            })
            .expect("persist the agent turns");

        let history = runtime.history_for("agent-history");
        assert_eq!(history.len(), 2, "{history:?}");
        assert_eq!(history[0]["role"], "user");
        assert_eq!(history[0]["content"], "第一个问题");
        assert_eq!(history[1]["role"], "assistant");
        assert_eq!(history[1]["content"], "第一个回答");
    }
}
