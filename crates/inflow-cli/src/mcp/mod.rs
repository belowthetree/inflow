//! MCP policy, permission-checked tool layer and output budgeting.
//!
//! The tool implementations are deliberately independent from the `rmcp`
//! transport: every method takes a typed input struct and returns a JSON-safe
//! [`serde_json::Value`] envelope, so permission and budget behaviour can be
//! tested without an external MCP client. [`crate::mcp_server`] registers the
//! same methods with the official `rmcp` SDK.
//!
//! Permission policy (mirrors the legacy Python MCP server):
//!
//! * read tools (`info_search`, `info_get`, `info_job_status`,
//!   `info_job_details`, `info_pipeline_settings_get`, `info_narratives_list`,
//!   `info_narratives_for_item`, `info_relations_for_item`,
//!   `info_entity_search`, `info_subscriptions_list`) are allowed by default;
//! * `info_capture`, `info_update` and `info_pipeline_settings_update` are
//!   denied unless [`McpPolicy::allow_write`] is true;
//! * `info_ask` is additionally denied unless [`McpPolicy::allow_ask`] is true,
//!   and uses the configured chat model only when [`McpPolicy::allow_llm`] is
//!   also true (otherwise answers stay extractive and fully local);
//! * persistent-memory scopes (`memory:read`, `memory:write`) are never granted
//!   by default and are *not* implied by read access. Only an explicit
//!   `memory:read` grant exposes the four read-only memory tools; no memory
//!   write tool exists in this release;
//! * capture accepts text or an HTTP(S) URL only - never file paths, SQL,
//!   shell commands, deletion, or secret content;
//! * every successful response is size-limited and every failure is structured.
//!   No traceback, path, secret or document body is leaked through an error.
//!
//! All business behaviour is delegated to [`inflow_core::IwCore`]; this module owns
//! only the policy gate, the Python-compatible wire shapes and the budget rules.

mod budget;
mod inputs;
mod policy;
mod tools;
mod wire;

#[cfg(test)]
mod tests;

pub use inputs::{
    EmptyInput, InfoAskInput, InfoCaptureInput, InfoEntitySearchInput, InfoFolderEntriesInput,
    InfoGetInput, InfoItemInput, InfoJobDetailsInput, InfoJobStatusInput, InfoNarrativesListInput,
    InfoPipelineSettingsUpdateInput, InfoSearchInput, InfoUpdateInput, InfoViewImageInput,
    MemoryFindInput, MemoryOverviewInput, MemoryReadInput,
};
pub use policy::{
    is_memory_tool, policy_from_flags, McpFlags, McpPolicy, MemoryScope, DEFAULT_MAX_OUTPUT_CHARS,
    DEFAULT_MAX_SEARCH_LIMIT, DEFAULT_MAX_TEXT_CHARS, INFO_TOOL_NAMES, MAX_MEMORY_FIND_LIMIT,
    MAX_MEMORY_READ_LIMIT, MAX_MEMORY_READ_OFFSET, MAX_SEARCH_OUTPUT_CHARS, MEMORY_READ_SCOPE,
    MEMORY_TOOL_NAMES, MEMORY_WRITE_SCOPE, MIN_OUTPUT_CHARS,
};
pub use tools::{McpImageOutcome, McpTools};
pub use wire::memory_scope_denied;
