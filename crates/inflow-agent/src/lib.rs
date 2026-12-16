//! inflow policy-gated tools, bounded model orchestration and streaming runs.
//!
//! The crate depends on domain/storage/rag only. Core composes the real ports;
//! no agent module depends back on `IwCore` or a desktop transport.
//!
//! [`registry`] is the only path from a model/plan to a tool handler, and
//! [`audit`] persists one summary row for every attempted invocation. The T0
//! contracts in [`contracts`] stay frozen: denials are data (a `ToolOutcome`
//! with `ok == false`, a frozen domain error, and a Python-compatible error
//! envelope in `output`), never exceptions.
//!
//! [`engine`] is the bounded model tool-calling loop: it streams text/tool
//! events, polls cancellation between turns and tool calls, and keeps every
//! tool invocation behind the registry.
//!
//! [`tools`] binds the real information and persistent-memory ports to that
//! registry (read-only by default, writes and memory opt-in), and
//! [`service`] picks the offline deterministic plan or the LLM loop while
//! routing both through the same policy and audit store.
//!
//! [`runs`] is the thread-safe table behind the streaming RPC contract: start,
//! append, read, finish, cancel, expiry, eviction and close of in-memory runs.
//! It never calls a model or the database; core composes it with
//! [`history`], the persisted conversation transcript over the existing
//! `agent_sessions`/`agent_messages` tables.

pub mod audit;
pub mod contracts;
pub mod engine;
pub mod history;
pub mod registry;
pub mod runs;
pub mod service;
pub mod tools;

pub use audit::{AgentAuditStore, AuditEntry, AuditRecord, DEFAULT_AUDIT_LIMIT};
pub use contracts::{
    AgentCancelResult, AgentEvent, AgentMode, AgentPolicy, AgentRunPage, AgentRunResult,
    AgentStartResult, AuditOutcome, EventType, ImageAttachment, InfoPort, MemoryReadPort,
    MemoryWritePort, PresentationPort, Risk, RunStatus, ToolCallRecord, ToolContext, ToolOutcome,
    ToolPhase, ToolSpec,
};
pub use engine::{
    system_prompt_for_language, AgentEngine, AgentRunOptions, DEFAULT_SYSTEM_PROMPT,
    INSUFFICIENT_EVIDENCE, MAX_PROMPT_CHARS,
};
pub use history::{
    append_message, ensure_session, finish_streaming_history, format_timestamp, get_session,
    list_sessions, list_sessions_page, normalize_session_id, start_streaming_history,
    truncate_title, AgentMessageFields, AgentMessageRole, AgentSessionDetail, AgentSessionList,
    AgentSessionMessage, AgentSessionSummary, AgentTurn, DEFAULT_SESSION_LIMIT,
    MAX_SESSION_ID_LENGTH, MAX_SESSION_LIMIT, MAX_SESSION_TITLE_LENGTH,
};
pub use registry::{
    outcome_error_code, parameters_schema, summarize_arguments, IntoHandlerOutput,
    ToolHandlerOutput, ToolRegistry, CODE_CONFIRMATION_REQUIRED, CODE_INTERNAL_ERROR,
    CODE_INVALID_ARGUMENTS, CODE_SCOPE_NOT_ALLOWED, CODE_TOOL_NOT_FOUND, CODE_WRITE_NOT_ALLOWED,
    MAX_ARGUMENT_SCHEMA_DEPTH,
};
pub use runs::{
    new_run_id, AgentRunRegistry, AgentRunRegistryConfig, RunClock, DEFAULT_CLOSE_TIMEOUT,
};
pub use service::{AgentService, AgentServiceOptions, DEFAULT_AGENT_LIMIT, MAX_AGENT_LIMIT};
pub use tools::{
    build_info_tools, register_presentation_tools, DEFAULT_ASK_LIMIT, DEFAULT_MEMORY_FIND_LIMIT,
    DEFAULT_SEARCH_LIMIT, MAX_ASK_LIMIT, MAX_MEMORY_FIND_LIMIT, MAX_MEMORY_FIND_OFFSET,
    MAX_SEARCH_LIMIT, MEMORY_READ_SCOPE, MEMORY_WRITE_SCOPE, READ_SCOPE, UI_PRESENT_SCOPE,
    WRITE_SCOPE,
};
