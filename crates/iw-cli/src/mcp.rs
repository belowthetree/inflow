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
//!   `info_narratives_for_item`, `info_relations_for_item`) are allowed by
//!   default;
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
//! All business behaviour is delegated to [`IwCore`]; this module owns only the
//! policy gate, the Python-compatible wire shapes and the budget rules.

use std::collections::BTreeSet;

use iw_core::dto::{CaptureTextInput, CaptureUrlInput, LibraryItem, PipelineSettings};
use iw_core::{AnswerMode, IwCore, IwError, SearchFilters, SearchMode};
use iw_domain::enums::{CloudPolicy, ItemType, SecurityLevel};
use rmcp::schemars;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::contracts::failure_envelope;

/// The explicit persistent-memory scope name.
pub const MEMORY_READ_SCOPE: &str = "memory:read";

/// The reserved persistent-memory write scope (no write tool exists yet).
pub const MEMORY_WRITE_SCOPE: &str = "memory:write";

/// Default serialized-response budget in characters.
pub const DEFAULT_MAX_OUTPUT_CHARS: usize = 16_000;

/// Default document-text budget in characters.
pub const DEFAULT_MAX_TEXT_CHARS: usize = 8_000;

/// Default `limit` ceiling shared by the read tools.
pub const DEFAULT_MAX_SEARCH_LIMIT: u32 = 20;

/// The smallest accepted serialized-response budget.
pub const MIN_OUTPUT_CHARS: usize = 256;

/// `memory_find` rejects `limit` above this value.
pub const MAX_MEMORY_FIND_LIMIT: u32 = 100;

/// `memory_read` rejects `limit` above this value.
pub const MAX_MEMORY_READ_LIMIT: u32 = 8_000;

/// `memory_read` rejects `offset` above this value.
pub const MAX_MEMORY_READ_OFFSET: u32 = 1_000_000;

/// `info_narratives_list` rejects `limit` above this value.
const MAX_NARRATIVES_LIMIT: u32 = 200;

/// `info_narratives_list` rejects `offset` above this value.
const MAX_NARRATIVES_OFFSET: u32 = 1_000_000;

/// The snippet budget of one `info_search` hit.
const MAX_SNIPPET_CHARS: usize = 400;

/// The number of citations `info_ask` keeps.
const MAX_CITATIONS: usize = 12;

/// The `memory_find` entry fields exposed to an MCP client.
const MEMORY_ENTRY_KEYS: [&str; 14] = [
    "entry_id",
    "kind",
    "status",
    "origin",
    "is_derived",
    "title",
    "intent",
    "pinned",
    "security_level",
    "cloud_policy",
    "evidence_state",
    "revision",
    "updated_at",
    "ref",
];

/// The `memory_read` entry metadata fields (no body, hash or path).
const MEMORY_READ_ENTRY_KEYS: [&str; 10] = [
    "entry_id",
    "kind",
    "status",
    "title",
    "revision",
    "security_level",
    "cloud_policy",
    "evidence_state",
    "pinned",
    "content_length",
];

/// Unconditionally registered info tools.
pub const INFO_TOOL_NAMES: [&str; 12] = [
    "info_search",
    "info_ask",
    "info_job_status",
    "info_get",
    "info_update",
    "info_capture",
    "info_job_details",
    "info_pipeline_settings_get",
    "info_pipeline_settings_update",
    "info_narratives_list",
    "info_narratives_for_item",
    "info_relations_for_item",
];

/// Tools registered only for an explicit `memory:read` grant.
pub const MEMORY_TOOL_NAMES: [&str; 4] = [
    "memory_status",
    "memory_overview",
    "memory_find",
    "memory_read",
];

/// Whether `name` is one of the conditionally registered memory tools.
#[must_use]
pub fn is_memory_tool(name: &str) -> bool {
    MEMORY_TOOL_NAMES.contains(&name)
}

/// One explicit persistent-memory scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemoryScope {
    /// The read-only memory tools.
    Read,
    /// The reserved memory write scope (no tool in this release).
    Write,
}

impl MemoryScope {
    /// The stable wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => MEMORY_READ_SCOPE,
            Self::Write => MEMORY_WRITE_SCOPE,
        }
    }

    /// Parse one scope name; unknown names are a validation error.
    ///
    /// # Errors
    ///
    /// `validation_error` (`field = "memory_scopes"`) for an unknown scope.
    pub fn parse(value: &str) -> Result<Self, IwError> {
        match value.trim() {
            MEMORY_READ_SCOPE => Ok(Self::Read),
            MEMORY_WRITE_SCOPE => Ok(Self::Write),
            _ => Err(IwError::validation(
                "memory_scopes",
                "memory_scopes contains an unsupported scope",
            )),
        }
    }
}

/// The capability policy of one MCP stdio session.
///
/// The defaults are intentionally read-only. Writes, answers, the configured
/// LLM and persistent-memory scopes each require an explicit grant; there is no
/// "local process means trusted" shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPolicy {
    /// Read tools are allowed (the historical default).
    pub allow_read: bool,
    /// `info_capture`, `info_update` and `info_pipeline_settings_update` are
    /// allowed.
    pub allow_write: bool,
    /// `info_ask` is allowed.
    pub allow_ask: bool,
    /// `info_ask` may use the configured chat model.
    pub allow_llm: bool,
    /// Serialized tool response budget in characters (at least [`MIN_OUTPUT_CHARS`]).
    pub max_output_chars: usize,
    /// Document-text budget in characters.
    pub max_text_chars: usize,
    /// `limit` ceiling of the read tools (1-100).
    pub max_search_limit: u32,
    /// Explicit persistent-memory scopes.
    pub memory_scopes: BTreeSet<MemoryScope>,
}

impl Default for McpPolicy {
    fn default() -> Self {
        Self {
            allow_read: true,
            allow_write: false,
            allow_ask: false,
            allow_llm: false,
            max_output_chars: DEFAULT_MAX_OUTPUT_CHARS,
            max_text_chars: DEFAULT_MAX_TEXT_CHARS,
            max_search_limit: DEFAULT_MAX_SEARCH_LIMIT,
            memory_scopes: BTreeSet::new(),
        }
    }
}

impl McpPolicy {
    /// Whether the explicit `memory:read` grant was given.
    #[must_use]
    pub fn allows_memory_read(&self) -> bool {
        self.memory_scopes.contains(&MemoryScope::Read)
    }

    /// Whether the reserved `memory:write` grant was given.
    #[must_use]
    pub fn allows_memory_write(&self) -> bool {
        self.memory_scopes.contains(&MemoryScope::Write)
    }

    /// Record one explicit memory grant.
    #[must_use]
    pub fn with_memory_scope(mut self, scope: MemoryScope) -> Self {
        self.memory_scopes.insert(scope);
        self
    }

    /// Validate the numeric policy ranges.
    ///
    /// # Errors
    ///
    /// `validation_error` for an output budget below [`MIN_OUTPUT_CHARS`] or a
    /// search limit outside 1-100.
    pub fn validate(&self) -> Result<(), IwError> {
        if self.max_output_chars < MIN_OUTPUT_CHARS {
            return Err(IwError::validation(
                "max_output_chars",
                format!("max_output_chars must be at least {MIN_OUTPUT_CHARS}"),
            ));
        }
        if !(1..=100).contains(&self.max_search_limit) {
            return Err(IwError::validation(
                "max_search_limit",
                "max_search_limit must be between 1 and 100",
            ));
        }
        Ok(())
    }
}

/// The raw CLI switches that feed [`policy_from_flags`], including environment
/// variables for the four grants (the caller supplies the environment lookup so
/// tests never have to mutate process state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpFlags {
    /// Read tools enabled (inverse of `--no-read`).
    pub allow_read: bool,
    /// `--allow-write`.
    pub allow_write: bool,
    /// `--allow-ask`.
    pub allow_ask: bool,
    /// `--allow-llm`.
    pub allow_llm: bool,
    /// `--allow-memory-read`.
    pub allow_memory_read: bool,
    /// `--allow-memory-write`.
    pub allow_memory_write: bool,
    /// `--max-output-chars`.
    pub max_output_chars: u32,
}

impl Default for McpFlags {
    fn default() -> Self {
        Self {
            allow_read: true,
            allow_write: false,
            allow_ask: false,
            allow_llm: false,
            allow_memory_read: false,
            allow_memory_write: false,
            max_output_chars: 16_000,
        }
    }
}

/// Merge CLI flags with the legacy `INFOWORLD_MCP_ALLOW_*` environment grants.
///
/// The environment is only consulted for the four capability grants. A value of
/// `1`, `true`, `yes` or `on` (case-insensitive, trimmed) is truthy; everything
/// else - including an absent variable - is false. `--no-read` never revokes a
/// memory scope and a memory scope never implies read access.
///
/// # Errors
///
/// `validation_error` for an invalid `max_output_chars` budget.
pub fn policy_from_flags(
    flags: &McpFlags,
    env: impl Fn(&str) -> Option<String>,
) -> Result<McpPolicy, IwError> {
    let allow_write = flags.allow_write || env_truthy(&env, "INFOWORLD_MCP_ALLOW_WRITE");
    let allow_ask = flags.allow_ask || env_truthy(&env, "INFOWORLD_MCP_ALLOW_ASK");
    let allow_llm = flags.allow_llm || env_truthy(&env, "INFOWORLD_MCP_ALLOW_LLM");
    let memory_read =
        flags.allow_memory_read || env_truthy(&env, "INFOWORLD_MCP_ALLOW_MEMORY_READ");
    let memory_write =
        flags.allow_memory_write || env_truthy(&env, "INFOWORLD_MCP_ALLOW_MEMORY_WRITE");
    let max_output_chars = usize::try_from(flags.max_output_chars).map_err(|_| {
        IwError::validation(
            "max_output_chars",
            "max_output_chars must be a non-negative integer",
        )
    })?;
    let mut policy = McpPolicy {
        allow_read: flags.allow_read,
        allow_write,
        allow_ask,
        allow_llm,
        max_output_chars,
        ..McpPolicy::default()
    };
    if memory_read {
        policy = policy.with_memory_scope(MemoryScope::Read);
    }
    if memory_write {
        policy = policy.with_memory_scope(MemoryScope::Write);
    }
    policy.validate()?;
    Ok(policy)
}

/// Evaluate one legacy truthy environment variable.
fn env_truthy(env: &impl Fn(&str) -> Option<String>, name: &str) -> bool {
    match env(name) {
        Some(value) => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        None => false,
    }
}

// ----------------------------------------------------------------------
// Typed tool inputs (the transport schema is generated from these types)
// ----------------------------------------------------------------------

/// Parameters of `info_search`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoSearchInput {
    /// Full-text search query over locally captured items.
    pub query: String,
    /// Maximum number of hits; defaults to 10 and is capped by the policy.
    #[serde(default)]
    pub limit: Option<i64>,
    /// Restrict the search to one item type (e.g. `note`, `webpage`).
    #[serde(default)]
    pub item_type: Option<String>,
    /// Retrieval mode: `hybrid` (default), `fts` or `vector`.
    #[serde(default)]
    pub mode: Option<String>,
    /// Restrict the search to one category.
    #[serde(default)]
    pub category: Option<String>,
    /// Restrict the search to items carrying all of these tags.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
}

/// Parameters of `info_ask`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoAskInput {
    /// Question answered from local evidence with numbered citations.
    pub question: String,
    /// Maximum number of evidence chunks; defaults to 8.
    #[serde(default)]
    pub limit: Option<i64>,
    /// Answer mode: `auto` (default), `extractive` or `llm`.
    #[serde(default)]
    pub mode: Option<String>,
}

/// Parameters of `info_job_status`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoJobStatusInput {
    /// One job id; mutually exclusive with `item_id`.
    #[serde(default)]
    pub job_id: Option<String>,
    /// List the jobs of one item id; mutually exclusive with `job_id`.
    #[serde(default)]
    pub item_id: Option<String>,
    /// Maximum number of jobs; defaults to 20.
    #[serde(default)]
    pub limit: Option<i64>,
}

/// Parameters of `info_get`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoGetInput {
    /// Item id (canonical UUID).
    pub item_id: String,
    /// Include the canonical document text; defaults to true.
    #[serde(default)]
    pub include_text: Option<bool>,
    /// Per-call text budget; can only tighten the policy value.
    #[serde(default)]
    pub max_text_chars: Option<i64>,
}

/// Parameters of `info_update`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoUpdateInput {
    /// Item id (canonical UUID).
    pub item_id: String,
    /// The revision the caller expects; a stale value is a `revision_conflict`.
    pub expected_revision: i64,
    /// New title (whitelisted metadata).
    #[serde(default)]
    pub title: Option<String>,
    /// New summary (`null` clears it).
    #[serde(default)]
    pub summary: Option<String>,
    /// New category (`null` clears it).
    #[serde(default)]
    pub category: Option<String>,
    /// Replacement tag list.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Whether the item may be sent to a remote model: `local_only` (default)
    /// or `cloud_allowed`. Remote model stages require `cloud_allowed`.
    #[serde(default)]
    pub cloud_policy: Option<String>,
}

/// Parameters of `info_capture`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoCaptureInput {
    /// Inline text note to persist; mutually exclusive with `url`.
    #[serde(default)]
    pub text: Option<String>,
    /// HTTP(S) URL captured as metadata only; mutually exclusive with `text`.
    #[serde(default)]
    pub url: Option<String>,
    /// Display title; defaults are derived from the text or URL.
    #[serde(default)]
    pub title: Option<String>,
    /// `normal` (default) or `private`; `secret` is refused.
    #[serde(default)]
    pub security_level: Option<String>,
    /// Whether the captured item may be sent to a remote model: `local_only`
    /// (default) or `cloud_allowed`.
    #[serde(default)]
    pub cloud_policy: Option<String>,
}

/// Parameters of `info_job_details`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoJobDetailsInput {
    /// One durable job id (canonical UUID).
    pub job_id: String,
}

/// Parameters of `info_pipeline_settings_update`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoPipelineSettingsUpdateInput {
    /// Pipeline settings with the same shape `info_pipeline_settings_get`
    /// returns under `settings`; unknown fields, stages or options and
    /// wrong-typed or out-of-range values are rejected without writing.
    pub settings: Value,
}

/// Parameters of `info_narratives_list`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoNarrativesListInput {
    /// Maximum number of narratives; defaults to 20 and is capped at 200.
    #[serde(default)]
    pub limit: Option<i64>,
    /// Row offset into the narrative page; defaults to 0.
    #[serde(default)]
    pub offset: Option<i64>,
}

/// Parameters of `info_narratives_for_item` and `info_relations_for_item`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InfoItemInput {
    /// Item id (canonical UUID).
    pub item_id: String,
}

/// The empty parameter object of `memory_status`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct EmptyInput {}

/// Parameters of `memory_overview`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct MemoryOverviewInput {
    /// `snapshot` (default) never silently switches to `live`.
    #[serde(default)]
    pub read_mode: Option<String>,
    /// Optional ISO-8601 instant for the overview.
    #[serde(default)]
    pub as_of: Option<String>,
}

/// Parameters of `memory_find`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct MemoryFindInput {
    /// Literal query over entry titles.
    #[serde(default)]
    pub query: Option<String>,
    /// Restrict to one memory kind.
    #[serde(default)]
    pub kind: Option<String>,
    /// Restrict to one memory status.
    #[serde(default)]
    pub status: Option<String>,
    /// Restrict to one memory intent.
    #[serde(default)]
    pub intent: Option<String>,
    /// Maximum number of entries; defaults to 20 and is capped at 100.
    #[serde(default)]
    pub limit: Option<i64>,
    /// Opaque keyset cursor returned by the previous page.
    #[serde(default)]
    pub cursor: Option<String>,
}

/// Parameters of `memory_read`.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct MemoryReadInput {
    /// Opaque `iwmem1.` reference returned by `memory_find`.
    #[serde(rename = "ref")]
    pub reference: String,
    /// Start offset in code points; defaults to 0.
    #[serde(default)]
    pub offset: Option<i64>,
    /// Page size in code points; defaults to 2000 and is capped at 8000.
    #[serde(default)]
    pub limit: Option<i64>,
}

// ----------------------------------------------------------------------
// Tool layer
// ----------------------------------------------------------------------

/// Permission-checked, transport-independent implementations of the tools.
pub struct McpTools<'a> {
    core: &'a IwCore,
    policy: McpPolicy,
}

impl<'a> McpTools<'a> {
    /// Bind the tool layer to one open core and one immutable policy.
    #[must_use]
    pub fn new(core: &'a IwCore, policy: McpPolicy) -> Self {
        Self { core, policy }
    }

    /// The policy in force for this tool layer.
    #[must_use]
    pub fn policy(&self) -> &McpPolicy {
        &self.policy
    }

    /// Hybrid search returning compact, citation-ready hits.
    #[must_use]
    pub fn info_search(&self, input: InfoSearchInput) -> Value {
        match self.try_info_search(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_search")),
        }
    }

    /// Answer one question from local evidence with citations.
    #[must_use]
    pub fn info_ask(&self, input: InfoAskInput) -> Value {
        match self.try_info_ask(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_ask")),
        }
    }

    /// Return parse/embedding job status for one job or one item.
    #[must_use]
    pub fn info_job_status(&self, input: InfoJobStatusInput) -> Value {
        match self.try_info_job_status(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_job_status")),
        }
    }

    /// Return one item's metadata, sources, assets and optionally its text.
    #[must_use]
    pub fn info_get(&self, input: InfoGetInput) -> Value {
        match self.try_info_get(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_get")),
        }
    }

    /// Update whitelisted metadata with optimistic concurrency.
    #[must_use]
    pub fn info_update(&self, input: InfoUpdateInput) -> Value {
        match self.try_info_update(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_update")),
        }
    }

    /// Capture text or an HTTP(S) URL (writes are deny-by-default).
    #[must_use]
    pub fn info_capture(&self, input: InfoCaptureInput) -> Value {
        match self.try_info_capture(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_capture")),
        }
    }

    /// One durable job plus its optional pipeline projection.
    #[must_use]
    pub fn info_job_details(&self, input: InfoJobDetailsInput) -> Value {
        match self.try_info_job_details(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_job_details")),
        }
    }

    /// The persisted pipeline settings plus every declared stage definition.
    #[must_use]
    pub fn info_pipeline_settings_get(&self) -> Value {
        match self.try_info_pipeline_settings_get() {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_pipeline_settings_get")),
        }
    }

    /// Strictly validate and persist the pipeline settings (writes need the
    /// explicit write grant).
    #[must_use]
    pub fn info_pipeline_settings_update(&self, input: InfoPipelineSettingsUpdateInput) -> Value {
        match self.try_info_pipeline_settings_update(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_pipeline_settings_update")),
        }
    }

    /// One page of narratives, most recently updated first.
    #[must_use]
    pub fn info_narratives_list(&self, input: InfoNarrativesListInput) -> Value {
        match self.try_info_narratives_list(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_narratives_list")),
        }
    }

    /// Every narrative that contains one item.
    #[must_use]
    pub fn info_narratives_for_item(&self, input: InfoItemInput) -> Value {
        match self.try_info_narratives_for_item(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_narratives_for_item")),
        }
    }

    /// Every relation that has one item on either end.
    #[must_use]
    pub fn info_relations_for_item(&self, input: InfoItemInput) -> Value {
        match self.try_info_relations_for_item(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("info_relations_for_item")),
        }
    }

    /// Aggregate persistent-memory status (metadata only).
    #[must_use]
    pub fn memory_status(&self) -> Value {
        match self.try_memory_status() {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("memory_status")),
        }
    }

    /// Composition/completeness/demand summary for the local audience.
    #[must_use]
    pub fn memory_overview(&self, input: MemoryOverviewInput) -> Value {
        match self.try_memory_overview(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("memory_overview")),
        }
    }

    /// Literal search over semantic memory entries (titles and refs only).
    #[must_use]
    pub fn memory_find(&self, input: MemoryFindInput) -> Value {
        match self.try_memory_find(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("memory_find")),
        }
    }

    /// Read one bounded page of a memory entry revision.
    #[must_use]
    pub fn memory_read(&self, input: MemoryReadInput) -> Value {
        match self.try_memory_read(input) {
            Ok(payload) => self.finish(payload),
            Err(error) => failure_envelope(&error, Some("memory_read")),
        }
    }

    // ------------------------------------------------------------------
    // Success paths
    // ------------------------------------------------------------------

    fn try_info_search(&self, input: InfoSearchInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_search"));
        }
        let limit = self.resolve_limit(input.limit, 10)?;
        let mode = match input.mode.as_deref() {
            Some(raw) => SearchMode::parse(raw)?,
            None => SearchMode::Hybrid,
        };
        let filters = build_filters(
            input.item_type.as_deref(),
            input.category.as_deref(),
            input.tags.as_deref(),
        )?;
        let data = self
            .core
            .search_hybrid(&input.query, limit, mode, &filters)?;

        let mut results: Vec<Value> = Vec::new();
        if let Some(hits) = data.get("hits").and_then(Value::as_array) {
            for hit in hits {
                results.push(self.compact_hit(hit));
            }
        }
        let mut fields = Map::new();
        fields.insert(
            "query".to_owned(),
            data.get("query").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "mode".to_owned(),
            data.get("mode").cloned().unwrap_or(Value::Null),
        );
        fields.insert("count".to_owned(), json!(results.len()));
        fields.insert("results".to_owned(), Value::Array(results));
        fields.insert(
            "degraded".to_owned(),
            data.get("degraded").cloned().unwrap_or(Value::Bool(false)),
        );
        fields.insert(
            "degraded_reason".to_owned(),
            data.get("degraded_reason").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "channels".to_owned(),
            data.get("channels").cloned().unwrap_or_else(|| json!({})),
        );
        if data.get("degraded").and_then(Value::as_bool) == Some(true) {
            fields.insert(
                "vector".to_owned(),
                vector_summary(data.get("vector").unwrap_or(&Value::Null)),
            );
        }
        Ok(success(fields))
    }

    fn try_info_ask(&self, input: InfoAskInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_ask"));
        }
        if !self.policy.allow_ask {
            return Ok(denied("ask", "info_ask"));
        }
        let limit = self.resolve_limit(input.limit, 8)?;
        let requested = match input.mode.as_deref() {
            Some(raw) => raw.trim().to_ascii_lowercase(),
            None => "auto".to_owned(),
        };
        if !matches!(requested.as_str(), "auto" | "extractive" | "llm") {
            return Err(IwError::validation(
                "mode",
                "mode must be one of: auto, extractive, llm",
            ));
        }
        if requested == "llm" && !self.policy.allow_llm {
            return Ok(denied("llm", "info_ask"));
        }
        let mode = if !self.policy.allow_llm {
            AnswerMode::Extractive
        } else {
            match requested.as_str() {
                "extractive" => AnswerMode::Extractive,
                "llm" => AnswerMode::Llm,
                _ => AnswerMode::Auto,
            }
        };
        let answer = self
            .core
            .ask(&input.question, limit, mode, &SearchFilters::none())?;
        let Value::Object(mut fields) = answer else {
            return Err(IwError::internal("answer payload is not an object"));
        };
        if let Some(Value::String(text)) = fields.get_mut("answer") {
            if text.chars().count() > self.policy.max_text_chars {
                let truncated: String = text.chars().take(self.policy.max_text_chars).collect();
                *text = format!("{truncated}…");
                fields.insert("truncated".to_owned(), Value::Bool(true));
            }
        }
        if let Some(Value::Array(citations)) = fields.get_mut("citations") {
            citations.truncate(MAX_CITATIONS);
        }
        fields.insert("ok".to_owned(), Value::Bool(true));
        Ok(Value::Object(fields))
    }

    fn try_info_job_status(&self, input: InfoJobStatusInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_job_status"));
        }
        if input.job_id.is_some() && input.item_id.is_some() {
            return Err(IwError::validation(
                "job_id",
                "provide either job_id or item_id, not both",
            ));
        }
        let limit = self.resolve_limit(input.limit, DEFAULT_MAX_SEARCH_LIMIT)?;
        if let Some(job_id) = input.job_id {
            let job_id = job_id.trim().to_owned();
            if job_id.is_empty() {
                return Err(IwError::validation("job_id", "job_id must be text"));
            }
            let payload = self.core.list_jobs(None, None, 500, 0)?;
            let found = payload
                .get("jobs")
                .and_then(Value::as_array)
                .and_then(|jobs| {
                    jobs.iter()
                        .find(|job| job.get("id").and_then(Value::as_str) == Some(&job_id))
                        .cloned()
                });
            let Some(job) = found else {
                return Err(IwError::job_not_found(&job_id));
            };
            let mut fields = Map::new();
            fields.insert("count".to_owned(), json!(1));
            fields.insert("jobs".to_owned(), Value::Array(vec![job]));
            return Ok(success(fields));
        }
        let item_filter = match input.item_id.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(IwError::validation("item_id", "item_id must be text"));
                }
                Some(trimmed)
            }
            None => None,
        };
        let payload = self.core.list_jobs(None, item_filter, limit, 0)?;
        let mut fields = Map::new();
        fields.insert(
            "count".to_owned(),
            payload.get("count").cloned().unwrap_or(json!(0)),
        );
        fields.insert(
            "jobs".to_owned(),
            payload.get("jobs").cloned().unwrap_or_else(|| json!([])),
        );
        Ok(success(fields))
    }

    fn try_info_get(&self, input: InfoGetInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_get"));
        }
        let include_text = input.include_text.unwrap_or(true);
        let text_limit = self.resolve_text_limit(input.max_text_chars)?;
        let Some(item) = self.core.get_item(&input.item_id)? else {
            return Err(IwError::item_not_found(&input.item_id));
        };
        if item.security_level == SecurityLevel::Secret {
            return Err(
                IwError::secret_not_supported("secret items are not exposed through MCP")
                    .with_detail("field", "security_level"),
            );
        }
        let document = document_payload(&item, include_text, text_limit);
        let mut fields = Map::new();
        fields.insert("item_id".to_owned(), Value::String(item.id.clone()));
        fields.insert("item".to_owned(), item_fields(&item));
        fields.insert("sources".to_owned(), item_sources(&item));
        fields.insert("assets".to_owned(), json!([]));
        fields.insert("document".to_owned(), document);
        fields.insert("revision".to_owned(), json!(item.revision));
        Ok(success(fields))
    }

    fn try_info_update(&self, input: InfoUpdateInput) -> Result<Value, IwError> {
        if !self.policy.allow_write {
            return Ok(denied("write", "info_update"));
        }
        let expected_revision = u32::try_from(input.expected_revision).map_err(|_| {
            IwError::validation(
                "expected_revision",
                "expected_revision must be a non-negative integer",
            )
        })?;
        let mut patch = Map::new();
        if let Some(title) = input.title {
            patch.insert("title".to_owned(), Value::String(title));
        }
        if let Some(summary) = input.summary {
            patch.insert("summary".to_owned(), Value::String(summary));
        }
        if let Some(category) = input.category {
            patch.insert("category".to_owned(), Value::String(category));
        }
        if let Some(tags) = input.tags {
            patch.insert(
                "tags".to_owned(),
                Value::Array(tags.into_iter().map(Value::String).collect()),
            );
        }
        if let Some(cloud_policy) = input.cloud_policy {
            let parsed = CloudPolicy::parse(&cloud_policy, "cloud_policy")?;
            patch.insert(
                "cloud_policy".to_owned(),
                Value::String(parsed.as_str().to_owned()),
            );
        }
        if patch.is_empty() {
            return Err(IwError::validation(
                "title",
                "provide at least one field to update",
            ));
        }
        let detail = self
            .core
            .update_item(&input.item_id, expected_revision, &patch)?;
        let mut fields = Map::new();
        fields.insert(
            "item_id".to_owned(),
            detail.get("id").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "revision".to_owned(),
            detail
                .get("current_revision")
                .cloned()
                .unwrap_or(Value::Null),
        );
        fields.insert("item".to_owned(), item_subset(&detail));
        Ok(success(fields))
    }

    fn try_info_capture(&self, input: InfoCaptureInput) -> Result<Value, IwError> {
        if !self.policy.allow_write {
            return Ok(denied("write", "info_capture"));
        }
        if input.text.is_some() && input.url.is_some() {
            return Err(IwError::validation(
                "text",
                "provide either text or url, not both",
            ));
        }
        if input.text.is_none() && input.url.is_none() {
            return Err(IwError::validation("text", "provide text or url"));
        }
        let security = match input.security_level.as_deref() {
            Some(raw) => SecurityLevel::parse(raw, "security_level")?,
            None => SecurityLevel::Normal,
        };
        if security == SecurityLevel::Secret {
            return Err(IwError::secret_not_supported(
                "secret content must not be captured through MCP",
            )
            .with_detail("field", "security_level"));
        }
        let cloud_policy = match input.cloud_policy.as_deref() {
            Some(raw) => Some(CloudPolicy::parse(raw, "cloud_policy")?),
            None => None,
        };
        let (captured, kind) = if let Some(text) = input.text {
            let captured = self.core.capture_text(CaptureTextInput {
                text,
                title: input.title,
                item_type: None,
                security_level: Some(security),
                cloud_policy,
                source_app: None,
                metadata: None,
            })?;
            (captured.item, "text")
        } else if let Some(url) = input.url {
            let captured = self.core.capture_url(CaptureUrlInput {
                url,
                title: input.title,
                security_level: Some(security),
                cloud_policy,
                source_app: None,
                metadata: None,
            })?;
            (captured.item, "url")
        } else {
            return Err(IwError::validation("text", "provide text or url"));
        };
        let mut fields = Map::new();
        fields.insert("item_id".to_owned(), Value::String(captured.id.clone()));
        fields.insert("captured".to_owned(), Value::String(kind.to_owned()));
        fields.insert("item".to_owned(), item_fields(&captured));
        fields.insert("sources".to_owned(), item_sources(&captured));
        Ok(success(fields))
    }

    fn try_info_job_details(&self, input: InfoJobDetailsInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_job_details"));
        }
        let details = self.core.desktop_job_details(&input.job_id)?;
        let Value::Object(fields) = serde_json::to_value(details)
            .map_err(|_| IwError::internal("job details payload is not serializable"))?
        else {
            return Err(IwError::internal("job details payload is not an object"));
        };
        Ok(success(fields))
    }

    fn try_info_pipeline_settings_get(&self) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_pipeline_settings_get"));
        }
        let view = self.core.desktop_pipeline_settings()?;
        let Value::Object(fields) = serde_json::to_value(view)
            .map_err(|_| IwError::internal("pipeline settings payload is not serializable"))?
        else {
            return Err(IwError::internal(
                "pipeline settings payload is not an object",
            ));
        };
        Ok(success(fields))
    }

    fn try_info_pipeline_settings_update(
        &self,
        input: InfoPipelineSettingsUpdateInput,
    ) -> Result<Value, IwError> {
        if !self.policy.allow_write {
            return Ok(denied("write", "info_pipeline_settings_update"));
        }
        let settings: PipelineSettings = serde_json::from_value(input.settings).map_err(|_| {
            IwError::validation(
                "settings",
                "settings must match the pipeline settings contract",
            )
        })?;
        let view = self.core.desktop_update_pipeline_settings(&settings)?;
        let Value::Object(fields) = serde_json::to_value(view)
            .map_err(|_| IwError::internal("pipeline settings payload is not serializable"))?
        else {
            return Err(IwError::internal(
                "pipeline settings payload is not an object",
            ));
        };
        Ok(success(fields))
    }

    fn try_info_narratives_list(&self, input: InfoNarrativesListInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_narratives_list"));
        }
        let limit = self.resolve_narratives_limit(input.limit)?;
        let offset = self.resolve_narratives_offset(input.offset)?;
        let narratives = self.core.list_narratives(limit, offset)?;
        let narratives = serde_json::to_value(narratives)
            .map_err(|_| IwError::internal("narrative payload is not serializable"))?;
        let count = narratives.as_array().map_or(0, Vec::len);
        let mut fields = Map::new();
        fields.insert("count".to_owned(), json!(count));
        fields.insert("limit".to_owned(), json!(limit));
        fields.insert("offset".to_owned(), json!(offset));
        fields.insert("narratives".to_owned(), narratives);
        Ok(success(fields))
    }

    fn try_info_narratives_for_item(&self, input: InfoItemInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_narratives_for_item"));
        }
        let Some(item) = self.core.get_item(&input.item_id)? else {
            return Err(IwError::item_not_found(&input.item_id));
        };
        let narratives = self.core.narratives_for_item(&item.id)?;
        let narratives = serde_json::to_value(narratives)
            .map_err(|_| IwError::internal("narrative payload is not serializable"))?;
        let count = narratives.as_array().map_or(0, Vec::len);
        let mut fields = Map::new();
        fields.insert("item_id".to_owned(), Value::String(item.id));
        fields.insert("count".to_owned(), json!(count));
        fields.insert("narratives".to_owned(), narratives);
        Ok(success(fields))
    }

    fn try_info_relations_for_item(&self, input: InfoItemInput) -> Result<Value, IwError> {
        if !self.policy.allow_read {
            return Ok(denied("read", "info_relations_for_item"));
        }
        let Some(item) = self.core.get_item(&input.item_id)? else {
            return Err(IwError::item_not_found(&input.item_id));
        };
        let relations = self.core.relations_for_item(&item.id)?;
        let relations = serde_json::to_value(relations)
            .map_err(|_| IwError::internal("relation payload is not serializable"))?;
        let count = relations.as_array().map_or(0, Vec::len);
        let mut fields = Map::new();
        fields.insert("item_id".to_owned(), Value::String(item.id));
        fields.insert("count".to_owned(), json!(count));
        fields.insert("relations".to_owned(), relations);
        Ok(success(fields))
    }

    fn try_memory_status(&self) -> Result<Value, IwError> {
        if !self.policy.allows_memory_read() {
            return Ok(denied_memory("memory_status"));
        }
        let mut payload = self.core.memory_status()?;
        strip_job_error_messages(&mut payload);
        let Value::Object(mut fields) = payload else {
            return Err(IwError::internal("memory status payload is not an object"));
        };
        fields.insert("ok".to_owned(), Value::Bool(true));
        Ok(Value::Object(fields))
    }

    fn try_memory_overview(&self, input: MemoryOverviewInput) -> Result<Value, IwError> {
        if !self.policy.allows_memory_read() {
            return Ok(denied_memory("memory_overview"));
        }
        let read_mode = match input.read_mode.as_deref() {
            Some(raw) => {
                let mode = raw.trim().to_ascii_lowercase();
                if !matches!(mode.as_str(), "snapshot" | "live") {
                    return Err(IwError::validation(
                        "read_mode",
                        "read_mode must be one of: snapshot, live",
                    ));
                }
                mode
            }
            None => "snapshot".to_owned(),
        };
        let payload = self.core.memory_overview(
            &read_mode,
            "local",
            input.as_of.as_deref().map(str::trim),
        )?;
        let Value::Object(mut fields) = payload else {
            return Err(IwError::internal(
                "memory overview payload is not an object",
            ));
        };
        fields.insert("ok".to_owned(), Value::Bool(true));
        Ok(Value::Object(fields))
    }

    fn try_memory_find(&self, input: MemoryFindInput) -> Result<Value, IwError> {
        if !self.policy.allows_memory_read() {
            return Ok(denied_memory("memory_find"));
        }
        let limit = match input.limit {
            Some(raw) => {
                let value = u32::try_from(raw).map_err(|_| {
                    IwError::validation("limit", "limit must be a non-negative integer")
                })?;
                if !(1..=MAX_MEMORY_FIND_LIMIT).contains(&value) {
                    return Err(IwError::validation(
                        "limit",
                        format!("limit must be between 1 and {MAX_MEMORY_FIND_LIMIT}"),
                    )
                    .with_detail("max", MAX_MEMORY_FIND_LIMIT));
                }
                value
            }
            None => 20,
        };
        let mut params = Map::new();
        params.insert("audience".to_owned(), Value::String("local".to_owned()));
        params.insert("limit".to_owned(), json!(limit));
        insert_optional_text(&mut params, "query", input.query.as_deref());
        insert_optional_text(&mut params, "kind", input.kind.as_deref());
        insert_optional_text(&mut params, "status", input.status.as_deref());
        insert_optional_text(&mut params, "intent", input.intent.as_deref());
        insert_optional_text(&mut params, "cursor", input.cursor.as_deref());
        let payload = self.core.memory_find(&Value::Object(params))?;
        let entries: Vec<Value> = payload
            .get("entries")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .map(|entry| pick_fields(entry, &MEMORY_ENTRY_KEYS))
                    .collect()
            })
            .unwrap_or_default();
        let mut fields = Map::new();
        fields.insert(
            "count".to_owned(),
            payload
                .get("count")
                .cloned()
                .unwrap_or(json!(entries.len())),
        );
        fields.insert("entries".to_owned(), Value::Array(entries));
        fields.insert(
            "cursor".to_owned(),
            payload.get("cursor").cloned().unwrap_or(Value::Null),
        );
        fields.insert(
            "audience".to_owned(),
            payload
                .get("audience")
                .cloned()
                .unwrap_or_else(|| Value::String("local".to_owned())),
        );
        fields.insert(
            "coverage".to_owned(),
            payload.get("coverage").cloned().unwrap_or(Value::Null),
        );
        Ok(success(fields))
    }

    fn try_memory_read(&self, input: MemoryReadInput) -> Result<Value, IwError> {
        if !self.policy.allows_memory_read() {
            return Ok(denied_memory("memory_read"));
        }
        let reference = input.reference.trim().to_owned();
        if reference.is_empty() {
            return Err(IwError::validation("ref", "ref must be text"));
        }
        let offset = match input.offset {
            Some(raw) => {
                let value = u32::try_from(raw).map_err(|_| {
                    IwError::validation("offset", "offset must be a non-negative integer")
                })?;
                if value > MAX_MEMORY_READ_OFFSET {
                    return Err(IwError::validation(
                        "offset",
                        format!("offset must be between 0 and {MAX_MEMORY_READ_OFFSET}"),
                    )
                    .with_detail("max", MAX_MEMORY_READ_OFFSET));
                }
                value
            }
            None => 0,
        };
        let limit = match input.limit {
            Some(raw) => {
                let value = u32::try_from(raw).map_err(|_| {
                    IwError::validation("limit", "limit must be a non-negative integer")
                })?;
                if !(1..=MAX_MEMORY_READ_LIMIT).contains(&value) {
                    return Err(IwError::validation(
                        "limit",
                        format!("limit must be between 1 and {MAX_MEMORY_READ_LIMIT}"),
                    )
                    .with_detail("max", MAX_MEMORY_READ_LIMIT));
                }
                value
            }
            None => 2_000,
        };
        let payload = self.core.memory_read(&reference, offset, limit, "local")?;
        let entry = payload
            .get("entry")
            .map(|entry| pick_fields(entry, &MEMORY_READ_ENTRY_KEYS))
            .unwrap_or_else(|| Value::Object(Map::new()));
        let content = payload.get("content").cloned().unwrap_or_else(|| json!(""));
        let mut fields = Map::new();
        fields.insert(
            "ref".to_owned(),
            payload
                .get("ref")
                .cloned()
                .unwrap_or(Value::String(reference)),
        );
        fields.insert(
            "current".to_owned(),
            payload
                .get("current")
                .cloned()
                .unwrap_or(Value::Bool(false)),
        );
        fields.insert(
            "revision".to_owned(),
            payload.get("revision").cloned().unwrap_or(Value::Null),
        );
        fields.insert("offset".to_owned(), json!(offset));
        fields.insert(
            "next_offset".to_owned(),
            payload.get("next_offset").cloned().unwrap_or(Value::Null),
        );
        fields.insert("content".to_owned(), content);
        fields.insert("entry".to_owned(), entry);
        fields.insert(
            "audience".to_owned(),
            payload
                .get("audience")
                .cloned()
                .unwrap_or_else(|| Value::String("local".to_owned())),
        );
        fields.insert(
            "coverage".to_owned(),
            payload.get("coverage").cloned().unwrap_or(Value::Null),
        );
        Ok(success(fields))
    }

    // ------------------------------------------------------------------
    // Input helpers
    // ------------------------------------------------------------------

    fn resolve_limit(&self, raw: Option<i64>, default: u32) -> Result<u32, IwError> {
        let limit = match raw {
            Some(value) => u32::try_from(value).map_err(|_| {
                IwError::validation("limit", "limit must be a non-negative integer")
            })?,
            None => default,
        };
        if !(1..=self.policy.max_search_limit).contains(&limit) {
            return Err(IwError::validation(
                "limit",
                format!(
                    "limit must be between 1 and {}",
                    self.policy.max_search_limit
                ),
            )
            .with_detail("max", self.policy.max_search_limit));
        }
        Ok(limit)
    }

    fn resolve_text_limit(&self, raw: Option<i64>) -> Result<usize, IwError> {
        match raw {
            Some(value) => {
                let value = usize::try_from(value).map_err(|_| {
                    IwError::validation(
                        "max_text_chars",
                        "max_text_chars must be a non-negative integer",
                    )
                })?;
                Ok(value.min(self.policy.max_text_chars))
            }
            None => Ok(self.policy.max_text_chars),
        }
    }

    fn resolve_narratives_limit(&self, raw: Option<i64>) -> Result<u32, IwError> {
        let limit = match raw {
            Some(value) => u32::try_from(value).map_err(|_| {
                IwError::validation("limit", "limit must be a non-negative integer")
            })?,
            None => 20,
        };
        if !(1..=MAX_NARRATIVES_LIMIT).contains(&limit) {
            return Err(IwError::validation(
                "limit",
                format!("limit must be between 1 and {MAX_NARRATIVES_LIMIT}"),
            )
            .with_detail("max", MAX_NARRATIVES_LIMIT));
        }
        Ok(limit)
    }

    fn resolve_narratives_offset(&self, raw: Option<i64>) -> Result<u32, IwError> {
        let offset = match raw {
            Some(value) => u32::try_from(value).map_err(|_| {
                IwError::validation("offset", "offset must be a non-negative integer")
            })?,
            None => 0,
        };
        if offset > MAX_NARRATIVES_OFFSET {
            return Err(IwError::validation(
                "offset",
                format!("offset must be between 0 and {MAX_NARRATIVES_OFFSET}"),
            )
            .with_detail("max", MAX_NARRATIVES_OFFSET));
        }
        Ok(offset)
    }

    // ------------------------------------------------------------------
    // Output size limiting
    // ------------------------------------------------------------------

    /// Apply the response budget to a successful payload; refusals and
    /// validation failures keep their fixed small envelope.
    fn finish(&self, payload: Value) -> Value {
        if payload.get("ok").and_then(Value::as_bool) != Some(true) {
            return payload;
        }
        fit(payload, self.policy.max_output_chars)
    }

    // ------------------------------------------------------------------
    // info_search helpers
    // ------------------------------------------------------------------

    fn compact_hit(&self, hit: &Value) -> Value {
        let snippet_text = hit
            .get("snippet")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let snippet_chars = snippet_text.chars().count();
        let snippet = if snippet_chars > MAX_SNIPPET_CHARS {
            let truncated: String = snippet_text.chars().take(MAX_SNIPPET_CHARS).collect();
            format!("{truncated}…")
        } else {
            snippet_text.to_owned()
        };
        let mut entry = Map::new();
        for key in [
            "item_id",
            "document_id",
            "chunk_id",
            "title",
            "primary_type",
            "category",
            "score",
            "source_locator",
            "fts_rank",
            "vector_rank",
            "vector_similarity",
        ] {
            entry.insert(key.to_owned(), hit.get(key).cloned().unwrap_or(Value::Null));
        }
        entry.insert(
            "tags".to_owned(),
            hit.get("tags").cloned().unwrap_or(json!([])),
        );
        entry.insert("snippet".to_owned(), Value::String(snippet));
        if snippet_chars > MAX_SNIPPET_CHARS {
            entry.insert("snippet_truncated".to_owned(), Value::Bool(true));
        }
        let mut sources: Vec<Value> = Vec::new();
        let lacks_locator = hit
            .get("source_locator")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty);
        if lacks_locator {
            if let Some(item_id) = hit.get("item_id").and_then(Value::as_str) {
                if let Ok(Some(item)) = self.core.get_item(item_id) {
                    if let Some(list) = item_sources(&item).as_array() {
                        sources.extend(list.iter().cloned());
                    }
                    entry.insert(
                        "source_locator".to_owned(),
                        item.source
                            .location
                            .clone()
                            .map_or(Value::Null, Value::String),
                    );
                }
            }
        }
        entry.insert("sources".to_owned(), Value::Array(sources));
        Value::Object(entry)
    }
}

// ----------------------------------------------------------------------
// Structured refusals
// ----------------------------------------------------------------------

fn denied(scope: &str, operation: &str) -> Value {
    json!({
        "ok": false,
        "error": {
            "code": format!("{scope}_not_allowed"),
            "message": format!("{scope} access is not enabled for this MCP client"),
            "details": {"operation": operation, "scope": scope},
        },
    })
}

fn denied_memory(operation: &str) -> Value {
    json!({
        "ok": false,
        "error": {
            "code": "memory_scope_not_allowed",
            "message": format!("{MEMORY_READ_SCOPE} is not enabled for this MCP client"),
            "details": {"operation": operation, "scope": MEMORY_READ_SCOPE},
        },
    })
}

/// The structured `memory_scope_not_allowed` refusal shared by the tool layer
/// and the transport-level guard for an unregistered memory tool.
#[must_use]
pub fn memory_scope_denied(operation: &str) -> Value {
    denied_memory(operation)
}

// ----------------------------------------------------------------------
// Python-compatible item/memory wire shapes
// ----------------------------------------------------------------------

fn success(fields: Map<String, Value>) -> Value {
    let mut map = fields;
    map.insert("ok".to_owned(), Value::Bool(true));
    Value::Object(map)
}

fn insert_optional_text(map: &mut Map<String, Value>, key: &str, raw: Option<&str>) {
    if let Some(raw) = raw {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            map.insert(key.to_owned(), Value::String(trimmed.to_owned()));
        }
    }
}

fn pick_fields(source: &Value, keys: &[&str]) -> Value {
    let mut map = Map::new();
    for key in keys {
        map.insert(
            (*key).to_owned(),
            source.get(*key).cloned().unwrap_or(Value::Null),
        );
    }
    Value::Object(map)
}

/// Item fields shared by `info_get` / `info_update` / `info_capture`.
///
/// The core facade exposes aggregated [`LibraryItem`] rows rather than the
/// legacy Python item-detail dictionary, so `summary` is `null` and
/// `cloud_policy` comes from the row; every other field keeps the Python name.
fn item_fields(item: &LibraryItem) -> Value {
    json!({
        "id": item.id,
        "title": item.title,
        "primary_type": item.primary_type.as_str(),
        "category": item.category,
        "format": item.format.map(|format| format.as_str()),
        "tags": item.tags,
        "summary": Value::Null,
        "current_revision": item.revision,
        "security_level": item.security_level.as_str(),
        "cloud_policy": item.cloud_policy.as_str(),
        "created_at": item.created_at,
        "updated_at": item.updated_at,
        "deleted_at": item.deleted_at,
    })
}

/// One source row in the Python `[{id, kind, uri, source_app, captured_at}]`
/// shape. The aggregated core row keeps one source descriptor, so the id and
/// source app are surfaced as `null` instead of being invented.
fn item_sources(item: &LibraryItem) -> Value {
    let uri = item
        .source
        .location
        .clone()
        .unwrap_or_else(|| item.source.label.clone());
    json!([{
        "id": Value::Null,
        "kind": item.source.kind.as_str(),
        "uri": uri,
        "source_app": Value::Null,
        "captured_at": item.created_at,
    }])
}

/// The whitelisted item field subset returned by `info_update`.
fn item_subset(detail: &Value) -> Value {
    let mut map = Map::new();
    for key in [
        "id",
        "title",
        "primary_type",
        "category",
        "tags",
        "summary",
        "current_revision",
        "updated_at",
    ] {
        map.insert(
            key.to_owned(),
            detail.get(key).cloned().unwrap_or(Value::Null),
        );
    }
    Value::Object(map)
}

fn document_payload(item: &LibraryItem, include_text: bool, text_limit: usize) -> Value {
    if item.content.is_empty() {
        return Value::Null;
    }
    let full_text = &item.content;
    let text_truncated = include_text && full_text.chars().count() > text_limit;
    let text = if include_text {
        full_text.chars().take(text_limit).collect::<String>()
    } else {
        String::new()
    };
    json!({
        "document_id": Value::Null,
        "revision": item.revision,
        "parser_id": Value::Null,
        "content_hash": Value::Null,
        "source_locator": item.source.location,
        "text": text,
        "text_truncated": text_truncated,
    })
}

/// Drop the free-text job error message from a memory status payload.
fn strip_job_error_messages(payload: &mut Value) {
    let Value::Object(fields) = payload else {
        return;
    };
    let Some(Value::Object(jobs)) = fields.get_mut("jobs") else {
        return;
    };
    for bucket in jobs.values_mut() {
        let Value::Object(bucket_fields) = bucket else {
            continue;
        };
        if let Some(Value::Object(latest)) = bucket_fields.get_mut("latest") {
            latest.remove("error_message");
        }
    }
}

const VECTOR_SUMMARY_KEYS: [&str; 9] = [
    "status",
    "generation",
    "chunk_count",
    "expected_chunk_count",
    "pending_chunks",
    "provider_id",
    "model",
    "dimensions",
    "usable",
];

fn vector_summary(vector: &Value) -> Value {
    let mut map = Map::new();
    if let Value::Object(source) = vector {
        for key in VECTOR_SUMMARY_KEYS {
            if let Some(value) = source.get(key) {
                map.insert(key.to_owned(), value.clone());
            }
        }
    }
    Value::Object(map)
}

fn build_filters(
    item_type: Option<&str>,
    category: Option<&str>,
    tags: Option<&[String]>,
) -> Result<SearchFilters, IwError> {
    let mut builder = SearchFilters::builder();
    if let Some(raw) = item_type {
        builder = builder.item_type(ItemType::parse(raw, "item_type")?);
    }
    builder = builder.category(category)?;
    builder = builder.tags(tags.unwrap_or(&[]))?;
    builder.build()
}

// ----------------------------------------------------------------------
// Output budget (Python `_fit` equivalent)
// ----------------------------------------------------------------------

/// Guarantee the payload fits `limit` characters of pretty JSON.
fn fit(payload: Value, limit: usize) -> Value {
    if json_size(&payload) <= limit {
        return payload;
    }
    let item_id = payload
        .get("item_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut fitted = payload;
    if let Value::Object(fields) = &mut fitted {
        fields.insert("output_truncated".to_owned(), Value::Bool(true));
    }
    shrink_strings(&mut fitted, 64);
    drop_tail_until_it_fits(&mut fitted, limit);
    if fitted.get("content").and_then(Value::as_str).is_some() && json_size(&fitted) > limit {
        truncate_field_to_fit(&mut fitted, "content", limit);
    }
    if fitted
        .get("document")
        .and_then(|document| document.get("text"))
        .and_then(Value::as_str)
        .is_some()
        && json_size(&fitted) > limit
    {
        truncate_nested_text_to_fit(&mut fitted, "document", "text", limit);
    }
    if json_size(&fitted) > limit {
        shrink_strings(&mut fitted, 128);
    }
    for key in ["assets", "revisions", "sources", "item", "document"] {
        if json_size(&fitted) <= limit {
            break;
        }
        if let Value::Object(fields) = &mut fitted {
            fields.remove(key);
        }
    }
    if json_size(&fitted) <= limit {
        return fitted;
    }
    shrink_strings(&mut fitted, 32);
    if json_size(&fitted) <= limit {
        return fitted;
    }
    let mut minimal = json!({
        "ok": true,
        "output_truncated": true,
        "message": "response truncated to output limit",
    });
    if let Some(item_id) = item_id {
        if let Value::Object(fields) = &mut minimal {
            fields.insert("item_id".to_owned(), Value::String(item_id));
        }
    }
    if json_size(&minimal) <= limit {
        return minimal;
    }
    json!({"ok": true, "output_truncated": true})
}

/// The serialized size of one pretty JSON value (Unicode code points).
fn json_size(value: &Value) -> usize {
    serde_json::to_string_pretty(value).map_or(usize::MAX, |text| text.chars().count())
}

/// Drop entries from the end of the result arrays until the payload fits.
fn drop_tail_until_it_fits(fitted: &mut Value, limit: usize) {
    for key in ["results", "items", "entries"] {
        if fitted.get(key).and_then(Value::as_array).is_none() {
            continue;
        }
        while json_size(fitted) > limit {
            let length = fitted
                .get(key)
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if length == 0 {
                break;
            }
            if key == "results" && length == 1 {
                shrink_strings(fitted, 32);
                if json_size(fitted) <= limit {
                    break;
                }
            }
            if let Some(Value::Array(items)) = fitted.get_mut(key) {
                items.pop();
            }
        }
        let length = fitted
            .get(key)
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if let Some(count) = fitted.get_mut("count") {
            if count.is_number() {
                *count = json!(length);
            }
        }
    }
}

const PRESERVED_STRING_KEYS: [&str; 9] = [
    "ok",
    "id",
    "item_id",
    "document_id",
    "revision",
    "code",
    "output_truncated",
    "text_truncated",
    "snippet_truncated",
];

/// Shrink long strings in place, preserving identity/flag keys.
fn shrink_strings(value: &mut Value, max_length: usize) {
    fn walk(value: &mut Value, max_length: usize, key: Option<&str>) {
        match value {
            Value::String(text) => {
                let preserved = key.is_some_and(|name| PRESERVED_STRING_KEYS.contains(&name));
                if preserved || text.chars().count() <= max_length {
                    return;
                }
                let truncated: String = text.chars().take(max_length).collect();
                *text = format!("{truncated}…");
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, max_length, None);
                }
            }
            Value::Object(fields) => {
                for (name, item) in fields.iter_mut() {
                    walk(item, max_length, Some(name.as_str()));
                }
            }
            _ => {}
        }
    }
    walk(value, max_length, None);
}

fn set_string_at(container: &mut Value, parent: Option<&str>, key: &str, value: String) -> bool {
    let target = match parent {
        Some(parent) => match container.get_mut(parent) {
            Some(target) => target,
            None => return false,
        },
        None => container,
    };
    match target {
        Value::Object(fields) => {
            fields.insert(key.to_owned(), Value::String(value));
            true
        }
        _ => false,
    }
}

/// Binary-search the largest prefix of a top-level string field that fits.
fn truncate_field_to_fit(container: &mut Value, key: &str, limit: usize) {
    let Some(original) = container.get(key).and_then(Value::as_str) else {
        return;
    };
    let chars: Vec<char> = original.chars().collect();
    binary_search_prefix(chars.len(), |length| {
        let prefix: String = chars[..length].iter().collect();
        set_string_at(container, None, key, prefix);
        let flag = format!("{key}_truncated");
        if let Value::Object(fields) = &mut *container {
            fields.insert(flag, Value::Bool(true));
        }
        json_size(container) <= limit
    });
}

/// Binary-search the largest prefix of `container[parent][key]` that fits.
fn truncate_nested_text_to_fit(container: &mut Value, parent: &str, key: &str, limit: usize) {
    let Some(original) = container
        .get(parent)
        .and_then(|inner| inner.get(key))
        .and_then(Value::as_str)
    else {
        return;
    };
    let chars: Vec<char> = original.chars().collect();
    binary_search_prefix(chars.len(), |length| {
        let prefix: String = chars[..length].iter().collect();
        set_string_at(container, Some(parent), key, prefix);
        let flag = format!("{key}_truncated");
        if let Some(Value::Object(fields)) = container.get_mut(parent) {
            fields.insert(flag, Value::Bool(true));
        }
        json_size(container) <= limit
    });
}

/// Find the largest fitting prefix length and leave the final prefix in place.
///
/// `apply` stores a candidate prefix and returns whether the container fits.
fn binary_search_prefix(total: usize, mut apply: impl FnMut(usize) -> bool) {
    let mut low = 0usize;
    let mut high = total;
    while low < high {
        let midpoint = low + (high - low).div_ceil(2);
        if apply(midpoint) {
            low = midpoint;
        } else {
            high = midpoint - 1;
        }
    }
    let _ = apply(low);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use iw_testkit::TempDataDir;

    use super::*;

    struct Fixture {
        _dir: TempDataDir,
        core: IwCore,
    }

    fn fixture() -> Fixture {
        let dir = TempDataDir::new();
        let core = IwCore::open(Some(dir.path())).expect("open the core");
        Fixture { _dir: dir, core }
    }

    fn error_code(payload: &Value) -> &str {
        payload["error"]["code"]
            .as_str()
            .unwrap_or_else(|| panic!("structured error code missing: {payload}"))
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(key, _value)| key == name)
                .map(|(_key, value)| value.clone())
        }
    }

    // ------------------------------------------------------------------
    // Policy
    // ------------------------------------------------------------------

    #[test]
    fn policy_defaults_match_the_python_contract() {
        let policy = McpPolicy::default();
        assert!(policy.allow_read);
        assert!(!policy.allow_write);
        assert!(!policy.allow_ask);
        assert!(!policy.allow_llm);
        assert_eq!(policy.max_output_chars, 16_000);
        assert_eq!(policy.max_text_chars, 8_000);
        assert_eq!(policy.max_search_limit, 20);
        assert!(policy.memory_scopes.is_empty());
        assert!(!policy.allows_memory_read());
        assert!(!policy.allows_memory_write());
        policy.validate().expect("defaults validate");
    }

    #[test]
    fn policy_validation_rejects_out_of_range_budgets() {
        let mut policy = McpPolicy {
            max_output_chars: MIN_OUTPUT_CHARS - 1,
            ..McpPolicy::default()
        };
        let error = policy.validate().expect_err("budget below the floor");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "max_output_chars");

        policy.max_output_chars = MIN_OUTPUT_CHARS;
        policy.max_search_limit = 0;
        let error = policy.validate().expect_err("zero search limit");
        assert_eq!(error.details()["field"], "max_search_limit");

        policy.max_search_limit = 101;
        assert!(policy.validate().is_err());
        policy.max_search_limit = 100;
        assert!(policy.validate().is_ok());
    }

    #[test]
    fn memory_scopes_are_explicit_and_independent() {
        assert_eq!(
            MemoryScope::parse(" memory:read ").expect("read scope"),
            MemoryScope::Read
        );
        assert_eq!(
            MemoryScope::parse("memory:write").expect("write scope"),
            MemoryScope::Write
        );
        assert!(MemoryScope::parse("memory:admin").is_err());
        assert!(MemoryScope::parse("info:read").is_err());

        let default = McpPolicy::default();
        assert!(!default.allows_memory_read());
        assert!(!default.allows_memory_write());

        let read = default.clone().with_memory_scope(MemoryScope::Read);
        assert!(read.allows_memory_read());
        assert!(!read.allows_memory_write());

        let write = default.with_memory_scope(MemoryScope::Write);
        assert!(!write.allows_memory_read());
        assert!(write.allows_memory_write());
    }

    #[test]
    fn cli_flags_and_environment_merge_into_the_policy() {
        let defaults = McpFlags::default();
        let policy = policy_from_flags(&defaults, env(&[])).expect("default policy");
        assert!(policy.allow_read);
        assert!(!policy.allow_write);
        assert!(!policy.allow_ask);
        assert!(!policy.allow_llm);
        assert!(!policy.allows_memory_read());

        let enabled = policy_from_flags(
            &defaults,
            env(&[
                ("INFOWORLD_MCP_ALLOW_WRITE", " TRUE "),
                ("INFOWORLD_MCP_ALLOW_ASK", "yes"),
                ("INFOWORLD_MCP_ALLOW_LLM", "On"),
                ("INFOWORLD_MCP_ALLOW_MEMORY_READ", "1"),
            ]),
        )
        .expect("environment grants");
        assert!(enabled.allow_write);
        assert!(enabled.allow_ask);
        assert!(enabled.allow_llm);
        assert!(enabled.allows_memory_read());
        assert!(!enabled.allows_memory_write());

        let disabled = policy_from_flags(
            &defaults,
            env(&[
                ("INFOWORLD_MCP_ALLOW_WRITE", "0"),
                ("INFOWORLD_MCP_ALLOW_ASK", "false"),
                ("INFOWORLD_MCP_ALLOW_LLM", ""),
            ]),
        )
        .expect("non-truthy environment");
        assert!(!disabled.allow_write);
        assert!(!disabled.allow_ask);
        assert!(!disabled.allow_llm);

        let flags = McpFlags {
            allow_read: false,
            allow_write: true,
            ..McpFlags::default()
        };
        let no_read_writer = policy_from_flags(&flags, env(&[])).expect("write without read");
        assert!(!no_read_writer.allow_read);
        assert!(no_read_writer.allow_write);

        let write_scope = policy_from_flags(
            &defaults,
            env(&[("INFOWORLD_MCP_ALLOW_MEMORY_WRITE", "true")]),
        )
        .expect("write scope");
        assert!(write_scope.allows_memory_write());
        assert!(!write_scope.allows_memory_read());

        let flags = McpFlags {
            allow_read: false,
            allow_memory_read: true,
            ..McpFlags::default()
        };
        let memory_only = policy_from_flags(&flags, env(&[])).expect("memory scope");
        assert!(!memory_only.allow_read);
        assert!(memory_only.allows_memory_read());

        let flags = McpFlags {
            max_output_chars: 100,
            ..McpFlags::default()
        };
        let error = policy_from_flags(&flags, env(&[])).expect_err("invalid budget");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "max_output_chars");
    }

    // ------------------------------------------------------------------
    // Default deny / structured refusals
    // ------------------------------------------------------------------

    #[test]
    fn tools_are_deny_by_default_and_writes_do_not_land() {
        let fixture = fixture();
        let tools = McpTools::new(&fixture.core, McpPolicy::default());

        let capture = tools.info_capture(InfoCaptureInput {
            text: Some("must not be written".to_owned()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(error_code(&capture), "write_not_allowed");
        assert_eq!(capture["error"]["details"]["operation"], "info_capture");
        assert_eq!(capture["error"]["details"]["scope"], "write");

        let update = tools.info_update(InfoUpdateInput {
            item_id: "00000000-0000-0000-0000-000000000000".to_owned(),
            expected_revision: 1,
            ..InfoUpdateInput::default()
        });
        assert_eq!(error_code(&update), "write_not_allowed");
        assert_eq!(fixture.core.list(10, 0).expect("list items").len(), 0);

        let ask = tools.info_ask(InfoAskInput {
            question: "anything".to_owned(),
            ..InfoAskInput::default()
        });
        assert_eq!(error_code(&ask), "ask_not_allowed");

        let status = tools.memory_status();
        assert_eq!(error_code(&status), "memory_scope_not_allowed");
        assert_eq!(status["error"]["details"]["scope"], MEMORY_READ_SCOPE);
        for payload in [
            tools.memory_overview(MemoryOverviewInput::default()),
            tools.memory_find(MemoryFindInput::default()),
            tools.memory_read(MemoryReadInput {
                reference: "iwmem1.unknown".to_owned(),
                ..MemoryReadInput::default()
            }),
        ] {
            assert_eq!(error_code(&payload), "memory_scope_not_allowed");
        }

        // Info reads stay available with the default policy.
        let search = tools.info_search(InfoSearchInput {
            query: "alpha".to_owned(),
            ..InfoSearchInput::default()
        });
        assert_eq!(search["ok"], true);
        let get = tools.info_get(InfoGetInput {
            item_id: "00000000-0000-0000-0000-000000000000".to_owned(),
            ..InfoGetInput::default()
        });
        assert_eq!(error_code(&get), "item_not_found");
        assert!(!get
            .to_string()
            .contains(fixture._dir.path().to_string_lossy().as_ref()));
    }

    #[test]
    fn no_read_blocks_reads_but_not_writes() {
        let fixture = fixture();
        let policy = McpPolicy {
            allow_read: false,
            allow_write: true,
            ..McpPolicy::default()
        };
        let tools = McpTools::new(&fixture.core, policy);

        let capture = tools.info_capture(InfoCaptureInput {
            text: Some("write despite no read".to_owned()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(capture["ok"], true);

        let search = tools.info_search(InfoSearchInput {
            query: "alpha".to_owned(),
            ..InfoSearchInput::default()
        });
        assert_eq!(error_code(&search), "read_not_allowed");
        let get = tools.info_get(InfoGetInput {
            item_id: "00000000-0000-0000-0000-000000000000".to_owned(),
            ..InfoGetInput::default()
        });
        assert_eq!(error_code(&get), "read_not_allowed");
        let jobs = tools.info_job_status(InfoJobStatusInput::default());
        assert_eq!(error_code(&jobs), "read_not_allowed");
        let ask = tools.info_ask(InfoAskInput {
            question: "anything".to_owned(),
            ..InfoAskInput::default()
        });
        assert_eq!(error_code(&ask), "read_not_allowed");
    }

    // ------------------------------------------------------------------
    // Info tool round trips
    // ------------------------------------------------------------------

    #[test]
    fn info_capture_search_get_and_update_round_trip() {
        let fixture = fixture();
        let policy = McpPolicy {
            allow_write: true,
            allow_ask: true,
            ..McpPolicy::default()
        };
        let tools = McpTools::new(&fixture.core, policy);

        let captured = tools.info_capture(InfoCaptureInput {
            text: Some("readable alpha body".to_owned()),
            title: Some("Read Alpha".to_owned()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(captured["ok"], true);
        assert_eq!(captured["captured"], "text");
        assert_eq!(captured["item"]["title"], "Read Alpha");
        assert_eq!(captured["item"]["security_level"], "normal");
        assert_eq!(captured["sources"][0]["kind"], "text");
        assert!(captured["sources"][0]["uri"]
            .as_str()
            .unwrap_or_default()
            .starts_with("inline:"));
        let item_id = captured["item_id"]
            .as_str()
            .expect("captured item id")
            .to_owned();

        let found = tools.info_search(InfoSearchInput {
            query: "alpha".to_owned(),
            ..InfoSearchInput::default()
        });
        assert_eq!(found["ok"], true);
        assert_eq!(found["count"], 1);
        assert_eq!(found["results"][0]["item_id"], item_id.as_str());
        assert_eq!(found["results"][0]["title"], "Read Alpha");
        assert!(found["results"][0]["snippet"].is_string());
        // Inline text documents carry no locator, so the hit is backfilled from
        // the item's source exactly like the Python server.
        assert_eq!(found["results"][0]["sources"][0]["kind"], "text");
        assert!(found["results"][0]["source_locator"]
            .as_str()
            .unwrap_or_default()
            .starts_with("inline:"));

        let detail = tools.info_get(InfoGetInput {
            item_id: item_id.clone(),
            ..InfoGetInput::default()
        });
        assert_eq!(detail["ok"], true);
        assert_eq!(detail["item"]["title"], "Read Alpha");
        assert_eq!(detail["item"]["format"], "text");
        assert_eq!(detail["document"]["text"], "readable alpha body");
        assert_eq!(detail["document"]["text_truncated"], false);
        assert_eq!(detail["revision"], 1);
        assert_eq!(detail["sources"][0]["kind"], "text");

        let metadata_only = tools.info_get(InfoGetInput {
            item_id: item_id.clone(),
            include_text: Some(false),
            ..InfoGetInput::default()
        });
        assert_eq!(metadata_only["document"]["text"], "");
        assert_eq!(metadata_only["document"]["text_truncated"], false);

        let short_policy = McpPolicy {
            max_text_chars: 8,
            ..McpPolicy::default()
        };
        let short_tools = McpTools::new(&fixture.core, short_policy);
        let short = short_tools.info_get(InfoGetInput {
            item_id: item_id.clone(),
            max_text_chars: Some(100),
            ..InfoGetInput::default()
        });
        assert_eq!(short["document"]["text"], "readable");
        assert_eq!(short["document"]["text_truncated"], true);
        let negative = short_tools.info_get(InfoGetInput {
            item_id: item_id.clone(),
            max_text_chars: Some(-1),
            ..InfoGetInput::default()
        });
        assert_eq!(error_code(&negative), "validation_error");
        assert_eq!(negative["error"]["details"]["field"], "max_text_chars");

        let updated = tools.info_update(InfoUpdateInput {
            item_id: item_id.clone(),
            expected_revision: 1,
            title: Some("Read Alpha 2".to_owned()),
            ..InfoUpdateInput::default()
        });
        assert_eq!(updated["ok"], true);
        assert_eq!(updated["revision"], 2);
        assert_eq!(updated["item"]["title"], "Read Alpha 2");

        let stale = tools.info_update(InfoUpdateInput {
            item_id: item_id.clone(),
            expected_revision: 1,
            title: Some("stale".to_owned()),
            ..InfoUpdateInput::default()
        });
        assert_eq!(error_code(&stale), "revision_conflict");

        let no_fields = tools.info_update(InfoUpdateInput {
            item_id: item_id.clone(),
            expected_revision: 2,
            ..InfoUpdateInput::default()
        });
        assert_eq!(error_code(&no_fields), "validation_error");
        assert_eq!(no_fields["error"]["details"]["field"], "title");

        let jobs = fixture
            .core
            .list_jobs(None, Some(&item_id), 10, 0)
            .expect("list jobs");
        let job_id = jobs["jobs"][0]["id"]
            .as_str()
            .expect("capture job id")
            .to_owned();
        let by_job = tools.info_job_status(InfoJobStatusInput {
            job_id: Some(job_id.clone()),
            ..InfoJobStatusInput::default()
        });
        assert_eq!(by_job["ok"], true);
        assert_eq!(by_job["count"], 1);
        assert_eq!(by_job["jobs"][0]["id"], job_id.as_str());
        let by_item = tools.info_job_status(InfoJobStatusInput {
            item_id: Some(item_id.clone()),
            ..InfoJobStatusInput::default()
        });
        assert_eq!(by_item["ok"], true);
        assert!(by_item["jobs"]
            .as_array()
            .expect("jobs array")
            .iter()
            .any(|job| job["id"] == job_id.as_str()));
        let both = tools.info_job_status(InfoJobStatusInput {
            job_id: Some(job_id),
            item_id: Some(item_id),
            ..InfoJobStatusInput::default()
        });
        assert_eq!(error_code(&both), "validation_error");
        assert_eq!(both["error"]["details"]["field"], "job_id");
        let missing_job = tools.info_job_status(InfoJobStatusInput {
            job_id: Some("00000000-0000-0000-0000-000000000000".to_owned()),
            ..InfoJobStatusInput::default()
        });
        assert_eq!(error_code(&missing_job), "job_not_found");
    }

    #[test]
    fn info_capture_validation_and_secret_rejection() {
        let fixture = fixture();
        let policy = McpPolicy {
            allow_write: true,
            ..McpPolicy::default()
        };
        let tools = McpTools::new(&fixture.core, policy);

        let both = tools.info_capture(InfoCaptureInput {
            text: Some("x".to_owned()),
            url: Some("https://example.com".to_owned()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(error_code(&both), "validation_error");
        assert_eq!(both["error"]["details"]["field"], "text");

        let neither = tools.info_capture(InfoCaptureInput::default());
        assert_eq!(error_code(&neither), "validation_error");
        assert_eq!(neither["error"]["details"]["field"], "text");

        let ftp = tools.info_capture(InfoCaptureInput {
            url: Some("ftp://example.com/file".to_owned()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(error_code(&ftp), "invalid_url");

        let empty_url = tools.info_capture(InfoCaptureInput {
            url: Some(String::new()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(error_code(&empty_url), "invalid_url");

        let empty_text = tools.info_capture(InfoCaptureInput {
            text: Some("   ".to_owned()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(error_code(&empty_text), "validation_error");

        let secret = tools.info_capture(InfoCaptureInput {
            text: Some("password".to_owned()),
            security_level: Some("secret".to_owned()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(error_code(&secret), "secret_not_supported");
        assert_eq!(secret["error"]["details"]["field"], "security_level");
        assert_eq!(fixture.core.list(10, 0).expect("list items").len(), 0);

        let private = tools.info_capture(InfoCaptureInput {
            text: Some("private note".to_owned()),
            security_level: Some("private".to_owned()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(private["ok"], true);
        assert_eq!(private["item"]["security_level"], "private");

        let url = tools.info_capture(InfoCaptureInput {
            url: Some("https://example.com/page".to_owned()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(url["ok"], true);
        assert_eq!(url["captured"], "url");
        assert_eq!(url["sources"][0]["kind"], "url");
    }

    #[test]
    fn info_ask_requires_ask_and_llm_capabilities() {
        let fixture = fixture();
        let default_tools = McpTools::new(&fixture.core, McpPolicy::default());
        let denied = default_tools.info_ask(InfoAskInput {
            question: "anything".to_owned(),
            ..InfoAskInput::default()
        });
        assert_eq!(error_code(&denied), "ask_not_allowed");

        let policy = McpPolicy {
            allow_ask: true,
            ..McpPolicy::default()
        };
        let tools = McpTools::new(&fixture.core, policy);
        let auto = tools.info_ask(InfoAskInput {
            question: "anything".to_owned(),
            ..InfoAskInput::default()
        });
        assert_eq!(auto["ok"], true);
        assert_eq!(auto["mode"], "extractive");

        let llm = tools.info_ask(InfoAskInput {
            question: "anything".to_owned(),
            mode: Some("llm".to_owned()),
            ..InfoAskInput::default()
        });
        assert_eq!(error_code(&llm), "llm_not_allowed");
        assert_eq!(llm["error"]["details"]["scope"], "llm");

        // With the llm capability granted but no provider configured, the core
        // reports the stable llm_unavailable code instead of fabricating text.
        let llm_policy = McpPolicy {
            allow_ask: true,
            allow_llm: true,
            ..McpPolicy::default()
        };
        let llm_tools = McpTools::new(&fixture.core, llm_policy);
        let unavailable = llm_tools.info_ask(InfoAskInput {
            question: "anything".to_owned(),
            mode: Some("llm".to_owned()),
            ..InfoAskInput::default()
        });
        assert_eq!(error_code(&unavailable), "llm_unavailable");

        let bad_mode = tools.info_ask(InfoAskInput {
            question: "anything".to_owned(),
            mode: Some("bogus".to_owned()),
            ..InfoAskInput::default()
        });
        assert_eq!(error_code(&bad_mode), "validation_error");
        assert_eq!(bad_mode["error"]["details"]["field"], "mode");

        let bad_limit = tools.info_ask(InfoAskInput {
            question: "anything".to_owned(),
            limit: Some(0),
            ..InfoAskInput::default()
        });
        assert_eq!(error_code(&bad_limit), "validation_error");
        assert_eq!(bad_limit["error"]["details"]["field"], "limit");
    }

    // ------------------------------------------------------------------
    // Persistent-memory tools
    // ------------------------------------------------------------------

    #[test]
    fn memory_find_read_and_status_round_trip() {
        let fixture = fixture();
        let created = fixture
            .core
            .memory_upsert(
                "note",
                "Mcp memory note",
                "Persistent memory body for MCP",
                None,
                None,
                None,
                None,
            )
            .expect("upsert memory entry");
        let entry_id = created["entry_id"].as_str().expect("entry id").to_owned();

        let policy = McpPolicy::default().with_memory_scope(MemoryScope::Read);
        let tools = McpTools::new(&fixture.core, policy);

        let found = tools.memory_find(MemoryFindInput {
            query: Some("Mcp memory note".to_owned()),
            ..MemoryFindInput::default()
        });
        assert_eq!(found["ok"], true);
        assert_eq!(found["count"], 1);
        assert_eq!(found["audience"], "local");
        let entry = &found["entries"][0];
        let keys: BTreeSet<&str> = entry
            .as_object()
            .expect("entry object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, MEMORY_ENTRY_KEYS.into_iter().collect());
        assert_eq!(entry["entry_id"], entry_id.as_str());
        assert_eq!(entry["status"], "active");
        assert_eq!(entry["kind"], "note");
        assert_eq!(entry["title"], "Mcp memory note");
        assert!(entry.get("content").is_none());
        let reference = entry["ref"].as_str().expect("opaque ref").to_owned();

        let empty = tools.memory_find(MemoryFindInput {
            kind: Some("preference".to_owned()),
            ..MemoryFindInput::default()
        });
        assert_eq!(empty["count"], 0);
        let bad_limit = tools.memory_find(MemoryFindInput {
            limit: Some(0),
            ..MemoryFindInput::default()
        });
        assert_eq!(error_code(&bad_limit), "validation_error");
        assert_eq!(bad_limit["error"]["details"]["field"], "limit");

        let read = tools.memory_read(MemoryReadInput {
            reference: reference.clone(),
            ..MemoryReadInput::default()
        });
        assert_eq!(read["ok"], true);
        assert_eq!(read["ref"], reference.as_str());
        assert_eq!(read["current"], true);
        assert_eq!(read["revision"], 1);
        assert_eq!(read["offset"], 0);
        assert_eq!(read["next_offset"], Value::Null);
        assert_eq!(read["content"], "Persistent memory body for MCP");
        assert_eq!(read["entry"]["content_length"], 30);
        assert!(read["entry"].get("content").is_none());

        let page = tools.memory_read(MemoryReadInput {
            reference: reference.clone(),
            offset: Some(11),
            limit: Some(6),
        });
        assert_eq!(page["content"], "memory");
        assert_eq!(page["next_offset"], 17);

        let invalid = tools.memory_read(MemoryReadInput {
            reference: "iwmem1.unknown".to_owned(),
            ..MemoryReadInput::default()
        });
        assert_eq!(error_code(&invalid), "memory_invalid_ref");

        let blank = tools.memory_read(MemoryReadInput {
            reference: "   ".to_owned(),
            ..MemoryReadInput::default()
        });
        assert_eq!(error_code(&blank), "validation_error");
        assert_eq!(blank["error"]["details"]["field"], "ref");

        let bad_offset = tools.memory_read(MemoryReadInput {
            reference,
            offset: Some(-1),
            ..MemoryReadInput::default()
        });
        assert_eq!(error_code(&bad_offset), "validation_error");
        assert_eq!(bad_offset["error"]["details"]["field"], "offset");

        let status = tools.memory_status();
        assert_eq!(status["ok"], true);
        assert!(status["schema_version"].is_number());
        assert!(status["jobs"].is_object());
        let rendered = status.to_string();
        assert!(!rendered.contains("error_message"));
        assert!(!rendered.contains(fixture._dir.path().to_string_lossy().as_ref()));

        let overview = tools.memory_overview(MemoryOverviewInput::default());
        assert_eq!(overview["ok"], true);
        assert_eq!(overview["read_mode"], "snapshot");
        assert_eq!(overview["state"], "bootstrap");
        let live = tools.memory_overview(MemoryOverviewInput {
            read_mode: Some("live".to_owned()),
            ..MemoryOverviewInput::default()
        });
        assert_eq!(live["ok"], true);
        assert_eq!(live["read_mode"], "live");
        let bad_mode = tools.memory_overview(MemoryOverviewInput {
            read_mode: Some("cloud".to_owned()),
            ..MemoryOverviewInput::default()
        });
        assert_eq!(error_code(&bad_mode), "validation_error");
        assert_eq!(bad_mode["error"]["details"]["field"], "read_mode");

        let write_only = McpTools::new(
            &fixture.core,
            McpPolicy::default().with_memory_scope(MemoryScope::Write),
        );
        assert_eq!(
            error_code(&write_only.memory_status()),
            "memory_scope_not_allowed"
        );
    }

    #[test]
    fn memory_status_payload_drops_free_text_job_errors() {
        let mut payload = json!({
            "counts": {"entries": 0},
            "jobs": {
                "memory_rebuild": {
                    "queued": 0,
                    "failed": 1,
                    "latest": {
                        "error_code": "memory_invalid_query",
                        "error_message": "boom C:\\Users\\someone\\data",
                    },
                },
            },
        });
        strip_job_error_messages(&mut payload);
        assert_eq!(
            payload["jobs"]["memory_rebuild"]["latest"],
            json!({"error_code": "memory_invalid_query"})
        );
    }

    // ------------------------------------------------------------------
    // Output budget
    // ------------------------------------------------------------------

    #[test]
    fn output_budget_truncates_a_long_item_detail() {
        let fixture = fixture();
        let policy = McpPolicy {
            allow_write: true,
            max_output_chars: 700,
            ..McpPolicy::default()
        };
        let tools = McpTools::new(&fixture.core, policy);
        let captured = tools.info_capture(InfoCaptureInput {
            text: Some("x".repeat(5_000)),
            ..InfoCaptureInput::default()
        });
        let item_id = captured["item_id"]
            .as_str()
            .expect("captured item id")
            .to_owned();
        let result = tools.info_get(InfoGetInput {
            item_id,
            ..InfoGetInput::default()
        });
        assert_eq!(result["ok"], true);
        assert!(json_size(&result) <= 700, "{}", json_size(&result));
        assert_eq!(result["output_truncated"], true);
        let text = result["document"]["text"].as_str().unwrap_or_default();
        assert!(text.chars().count() < 5_000);
    }

    #[test]
    fn output_budget_truncates_a_long_memory_read() {
        let fixture = fixture();
        fixture
            .core
            .memory_upsert(
                "note",
                "Long memory",
                &"x".repeat(4_000),
                None,
                None,
                None,
                None,
            )
            .expect("upsert long memory");
        let found = fixture
            .core
            .memory_find(&json!({"query": "Long memory"}))
            .expect("find long memory");
        let reference = found["entries"][0]["ref"]
            .as_str()
            .expect("opaque ref")
            .to_owned();
        let policy = McpPolicy {
            max_output_chars: 800,
            ..McpPolicy::default().with_memory_scope(MemoryScope::Read)
        };
        let tools = McpTools::new(&fixture.core, policy);
        let result = tools.memory_read(MemoryReadInput {
            reference,
            ..MemoryReadInput::default()
        });
        assert_eq!(result["ok"], true);
        assert!(json_size(&result) <= 800, "{}", json_size(&result));
        assert_eq!(result["output_truncated"], true);
        let content = result["content"].as_str().unwrap_or_default();
        assert!(content.chars().count() < 4_000);
    }

    #[test]
    fn output_budget_drops_search_tail_and_updates_count() {
        let payload = json!({
            "ok": true,
            "query": "needle",
            "mode": "hybrid",
            "count": 20,
            "results": (0..20)
                .map(|index| json!({
                    "item_id": format!("0190a5c0-7a3b-7c1d-8e2f-0123456789{index:02}"),
                    "document_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ab",
                    "chunk_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ac",
                    "title": "title",
                    "snippet": "y".repeat(200),
                }))
                .collect::<Vec<Value>>(),
            "degraded": false,
        });
        let fitted = fit(payload, 400);
        assert!(json_size(&fitted) <= 400);
        assert_eq!(fitted["output_truncated"], true);
        let results = fitted["results"].as_array().expect("results array");
        assert!(results.len() < 20);
        assert_eq!(fitted["count"], results.len());
    }

    #[test]
    fn content_and_document_truncation_set_their_flags() {
        let mut container = json!({
            "ok": true,
            "ref": "iwmem1.example",
            "content": "z".repeat(2_000),
            "entry": {"entry_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ab"},
        });
        truncate_field_to_fit(&mut container, "content", 300);
        assert!(json_size(&container) <= 300);
        assert_eq!(container["content_truncated"], true);

        let mut detail = json!({
            "ok": true,
            "item_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ab",
            "document": {
                "document_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ac",
                "text": "w".repeat(2_000),
                "text_truncated": false,
            },
        });
        truncate_nested_text_to_fit(&mut detail, "document", "text", 300);
        assert!(json_size(&detail) <= 300);
        assert_eq!(detail["document"]["text_truncated"], true);
        assert!(
            detail["document"]["text"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .count()
                < 2_000
        );

        // The smallest fallback still returns a valid JSON envelope.
        let huge = json!({
            "ok": true,
            "item_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ab",
            "payload": "q".repeat(10_000),
        });
        let minimal = fit(huge, MIN_OUTPUT_CHARS);
        assert!(json_size(&minimal) <= MIN_OUTPUT_CHARS);
        assert_eq!(minimal["output_truncated"], true);
    }

    // ------------------------------------------------------------------
    // Job details, pipeline settings, narratives and relations
    // ------------------------------------------------------------------

    const UNKNOWN_ID: &str = "00000000-0000-0000-0000-000000000000";

    #[test]
    fn new_read_tools_are_registered_and_deny_reads_when_disabled() {
        assert_eq!(INFO_TOOL_NAMES.len(), 12);
        for name in [
            "info_job_details",
            "info_pipeline_settings_get",
            "info_pipeline_settings_update",
            "info_narratives_list",
            "info_narratives_for_item",
            "info_relations_for_item",
        ] {
            assert!(INFO_TOOL_NAMES.contains(&name), "missing {name}");
        }

        let fixture = fixture();
        let no_read = McpTools::new(
            &fixture.core,
            McpPolicy {
                allow_read: false,
                allow_write: true,
                ..McpPolicy::default()
            },
        );
        for payload in [
            no_read.info_job_details(InfoJobDetailsInput {
                job_id: UNKNOWN_ID.to_owned(),
            }),
            no_read.info_pipeline_settings_get(),
            no_read.info_narratives_list(InfoNarrativesListInput::default()),
            no_read.info_narratives_for_item(InfoItemInput {
                item_id: UNKNOWN_ID.to_owned(),
            }),
            no_read.info_relations_for_item(InfoItemInput {
                item_id: UNKNOWN_ID.to_owned(),
            }),
        ] {
            assert_eq!(error_code(&payload), "read_not_allowed");
        }

        let write_denied = McpTools::new(&fixture.core, McpPolicy::default());
        let update = write_denied.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
            settings: Value::Null,
        });
        assert_eq!(error_code(&update), "write_not_allowed");
        assert_eq!(
            update["error"]["details"]["operation"],
            "info_pipeline_settings_update"
        );
        assert_eq!(update["error"]["details"]["scope"], "write");
    }

    #[test]
    fn job_details_cover_pipeline_and_non_pipeline_jobs() {
        let fixture = fixture();
        let tools = McpTools::new(
            &fixture.core,
            McpPolicy {
                allow_write: true,
                ..McpPolicy::default()
            },
        );
        let captured = tools.info_capture(InfoCaptureInput {
            text: Some("任务详情的虚构正文。".to_owned()),
            title: Some("任务详情".to_owned()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(captured["ok"], true);
        let item_id = captured["item_id"]
            .as_str()
            .expect("captured item id")
            .to_owned();

        let jobs = fixture
            .core
            .list_jobs(None, Some(&item_id), 10, 0)
            .expect("list jobs");
        let jobs = jobs["jobs"].as_array().expect("jobs array");
        let job_id_of = |job_type: &str| -> String {
            jobs.iter()
                .find(|job| job["type"] == job_type)
                .and_then(|job| job["id"].as_str())
                .unwrap_or_else(|| panic!("a {job_type} job: {jobs:?}"))
                .to_owned()
        };
        let embed_id = job_id_of("embed_document");
        let pipeline_id = job_id_of("process_pipeline");

        // A non-pipeline job still returns the full task-center row, with no
        // pipeline projection.
        let embed = tools.info_job_details(InfoJobDetailsInput {
            job_id: embed_id.clone(),
        });
        assert_eq!(embed["ok"], true);
        assert!(embed["pipeline"].is_null(), "no projection: {embed}");
        let job = &embed["job"];
        let keys: BTreeSet<&str> = job
            .as_object()
            .expect("job object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "id",
                "itemId",
                "itemTitle",
                "type",
                "status",
                "progress",
                "attempts",
                "maxAttempts",
                "errorCode",
                "errorMessage",
                "createdAt",
                "updatedAt",
                "startedAt",
                "finishedAt",
                "nextAttemptAt",
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(job["id"], embed_id.as_str());
        assert_eq!(job["itemId"], item_id.as_str());
        assert_eq!(job["type"], "embed_document");
        assert_eq!(job["status"], "queued");
        assert!(job["createdAt"]
            .as_str()
            .is_some_and(|value| chrono::DateTime::parse_from_rfc3339(value).is_ok()));

        // The pipeline projection only exists once a worker claimed the job;
        // the in-process pass records three stage attempts and durable logs.
        fixture.core.process_jobs(usize::MAX).expect("worker pass");
        let details = tools.info_job_details(InfoJobDetailsInput {
            job_id: pipeline_id.clone(),
        });
        assert_eq!(details["ok"], true, "pipeline details: {details}");
        let pipeline = &details["pipeline"];
        assert!(pipeline.is_object(), "pipeline projection: {details}");
        assert_eq!(pipeline["jobId"], pipeline_id.as_str());
        assert_eq!(pipeline["itemId"], item_id.as_str());
        assert_eq!(pipeline["status"], "succeeded");
        assert_eq!(pipeline["stages"].as_array().map(Vec::len), Some(3));
        assert!(pipeline["stages"][0]["stageId"].is_string());
        assert!(pipeline["stages"][0]["attempt"].is_number());
        assert!(!pipeline["logs"].as_array().expect("logs").is_empty());
        assert!(pipeline["logs"][0]["event"].is_string());

        let invalid = tools.info_job_details(InfoJobDetailsInput {
            job_id: "not-an-id".to_owned(),
        });
        assert_eq!(error_code(&invalid), "validation_error");
        assert_eq!(invalid["error"]["details"]["field"], "job_id");
        let unknown = tools.info_job_details(InfoJobDetailsInput {
            job_id: UNKNOWN_ID.to_owned(),
        });
        assert_eq!(error_code(&unknown), "job_not_found");
    }

    #[test]
    fn pipeline_settings_round_trip_and_strict_validation() {
        let fixture = fixture();
        let tools = McpTools::new(
            &fixture.core,
            McpPolicy {
                allow_write: true,
                ..McpPolicy::default()
            },
        );

        let initial = tools.info_pipeline_settings_get();
        assert_eq!(initial["ok"], true);
        assert_eq!(initial["settings"]["version"], 1);
        assert_eq!(initial["settings"]["enabled"], true);
        assert_eq!(
            initial["settings"]["stages"].as_array().map(Vec::len),
            Some(3)
        );
        assert_eq!(initial["definitions"].as_array().map(Vec::len), Some(3));
        assert_eq!(initial["definitions"][0]["id"], "semantic_classification");
        assert_eq!(initial["definitions"][1]["ordinal"], 20);

        let before = initial["settings"].clone();
        let mut updated = before.clone();
        updated["enabled"] = json!(false);
        updated["stages"][1]["enabled"] = json!(false);
        updated["stages"][0]["options"]["max_tags"] = json!(5);
        let applied = tools
            .info_pipeline_settings_update(InfoPipelineSettingsUpdateInput { settings: updated });
        assert_eq!(applied["ok"], true, "settings update: {applied}");
        assert_eq!(applied["settings"]["enabled"], false);
        assert_eq!(applied["settings"]["stages"][1]["enabled"], false);
        assert_eq!(
            applied["settings"]["stages"][0]["options"]["max_tags"].as_f64(),
            Some(5.0)
        );
        let persisted = tools.info_pipeline_settings_get();
        assert_eq!(persisted["settings"], applied["settings"]);

        // Unknown stage, unknown option, wrong kind and out-of-range values are
        // rejected by the core, and every rejection writes nothing.
        let mut unknown_stage = persisted["settings"].clone();
        unknown_stage["stages"]
            .as_array_mut()
            .expect("stages array")
            .push(json!({"id": "unknown_stage", "enabled": true, "options": {}}));
        let rejected = tools.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
            settings: unknown_stage,
        });
        assert_eq!(error_code(&rejected), "validation_error");

        let mut unknown_option = persisted["settings"].clone();
        unknown_option["stages"][0]["options"]["bogus_option"] = json!(true);
        let rejected = tools.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
            settings: unknown_option,
        });
        assert_eq!(error_code(&rejected), "validation_error");

        let mut wrong_kind = persisted["settings"].clone();
        wrong_kind["stages"][0]["options"]["max_tags"] = json!(true);
        let rejected = tools.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
            settings: wrong_kind,
        });
        assert_eq!(error_code(&rejected), "validation_error");

        let mut out_of_range = persisted["settings"].clone();
        out_of_range["stages"][0]["options"]["max_tags"] = json!(99);
        let rejected = tools.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
            settings: out_of_range,
        });
        assert_eq!(error_code(&rejected), "validation_error");

        // A structural type error returns a fixed message and never echoes the
        // supplied value.
        let mut wrong_type = persisted["settings"].clone();
        wrong_type["enabled"] = json!("leak-marker");
        let rejected = tools.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
            settings: wrong_type,
        });
        assert_eq!(error_code(&rejected), "validation_error");
        assert_eq!(rejected["error"]["details"]["field"], "settings");
        assert_eq!(
            rejected["error"]["message"],
            "settings must match the pipeline settings contract"
        );
        assert!(!rejected.to_string().contains("leak-marker"), "{rejected}");

        assert_eq!(
            tools.info_pipeline_settings_get()["settings"],
            persisted["settings"]
        );
    }

    #[test]
    fn narratives_and_relations_are_readable_and_validate_items() {
        let fixture = fixture();
        let tools = McpTools::new(
            &fixture.core,
            McpPolicy {
                allow_write: true,
                ..McpPolicy::default()
            },
        );

        let empty = tools.info_narratives_list(InfoNarrativesListInput::default());
        assert_eq!(empty["ok"], true);
        assert_eq!(empty["count"], 0);
        assert_eq!(empty["limit"], 20);
        assert_eq!(empty["offset"], 0);
        assert_eq!(empty["narratives"], json!([]));

        let first = tools.info_capture(InfoCaptureInput {
            text: Some("叙事与关联的虚构正文甲。".to_owned()),
            title: Some("叙事关联甲".to_owned()),
            ..InfoCaptureInput::default()
        });
        let second = tools.info_capture(InfoCaptureInput {
            text: Some("叙事与关联的虚构正文乙。".to_owned()),
            title: Some("叙事关联乙".to_owned()),
            ..InfoCaptureInput::default()
        });
        assert_eq!(first["ok"], true);
        assert_eq!(second["ok"], true);
        let first_id = first["item_id"].as_str().expect("first item id").to_owned();
        let second_id = second["item_id"]
            .as_str()
            .expect("second item id")
            .to_owned();

        // Both notes are processed locally (no model): the rule-based relation
        // stage links them by their shared category, while no narrative is
        // fabricated.
        fixture.core.process_jobs(usize::MAX).expect("worker pass");

        let narratives = tools.info_narratives_for_item(InfoItemInput {
            item_id: first_id.clone(),
        });
        assert_eq!(narratives["ok"], true);
        assert_eq!(narratives["item_id"], first_id.as_str());
        assert_eq!(narratives["count"], 0);
        assert_eq!(narratives["narratives"], json!([]));

        let relations = tools.info_relations_for_item(InfoItemInput {
            item_id: first_id.clone(),
        });
        assert_eq!(relations["ok"], true, "relations: {relations}");
        assert_eq!(relations["item_id"], first_id.as_str());
        assert_eq!(relations["count"], 1);
        let relation = &relations["relations"][0];
        let mut endpoints = [first_id.clone(), second_id.clone()];
        endpoints.sort();
        assert_eq!(relation["from_item_id"], endpoints[0].as_str());
        assert_eq!(relation["to_item_id"], endpoints[1].as_str());
        assert_eq!(relation["kind"], "related_to");
        assert_eq!(relation["origin"], "pipeline");
        assert!(relation["score"]
            .as_f64()
            .is_some_and(|score| (score - 0.4).abs() < 1e-9));
        assert!(relation["created_at"].is_string());

        // The other endpoint sees the same edge.
        let mirrored = tools.info_relations_for_item(InfoItemInput {
            item_id: second_id.clone(),
        });
        assert_eq!(mirrored["count"], 1);
        assert_eq!(mirrored["relations"][0]["id"], relation["id"]);

        let bad_limit = tools.info_narratives_list(InfoNarrativesListInput {
            limit: Some(0),
            offset: None,
        });
        assert_eq!(error_code(&bad_limit), "validation_error");
        assert_eq!(bad_limit["error"]["details"]["field"], "limit");
        let too_many = tools.info_narratives_list(InfoNarrativesListInput {
            limit: Some(201),
            offset: None,
        });
        assert_eq!(error_code(&too_many), "validation_error");
        let bad_offset = tools.info_narratives_list(InfoNarrativesListInput {
            limit: None,
            offset: Some(-1),
        });
        assert_eq!(error_code(&bad_offset), "validation_error");
        assert_eq!(bad_offset["error"]["details"]["field"], "offset");
        let too_far = tools.info_narratives_list(InfoNarrativesListInput {
            limit: None,
            offset: Some(1_000_001),
        });
        assert_eq!(error_code(&too_far), "validation_error");
        let far = tools.info_narratives_list(InfoNarrativesListInput {
            limit: Some(1),
            offset: Some(1_000_000),
        });
        assert_eq!(far["ok"], true);
        assert_eq!(far["count"], 0);

        let invalid = tools.info_narratives_for_item(InfoItemInput {
            item_id: "not-an-id".to_owned(),
        });
        assert_eq!(error_code(&invalid), "validation_error");
        assert_eq!(invalid["error"]["details"]["field"], "item_id");
        let invalid_relation = tools.info_relations_for_item(InfoItemInput {
            item_id: "not-an-id".to_owned(),
        });
        assert_eq!(error_code(&invalid_relation), "validation_error");
        assert_eq!(invalid_relation["error"]["details"]["field"], "item_id");
        let unknown_narrative = tools.info_narratives_for_item(InfoItemInput {
            item_id: UNKNOWN_ID.to_owned(),
        });
        assert_eq!(error_code(&unknown_narrative), "item_not_found");
        let unknown_relation = tools.info_relations_for_item(InfoItemInput {
            item_id: UNKNOWN_ID.to_owned(),
        });
        assert_eq!(error_code(&unknown_relation), "item_not_found");
    }
}
