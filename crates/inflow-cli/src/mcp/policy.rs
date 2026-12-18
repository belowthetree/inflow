use inflow_core::IwError;
use std::collections::BTreeSet;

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
pub(super) const MAX_NARRATIVES_LIMIT: u32 = 200;

/// `info_narratives_list` rejects `offset` above this value.
pub(super) const MAX_NARRATIVES_OFFSET: u32 = 1_000_000;

/// `info_entity_search` returns ten hits when the caller passes no `limit`.
pub(super) const DEFAULT_ENTITY_SEARCH_LIMIT: u32 = 10;

/// `info_entity_search` rejects `limit` outside 1-20.
pub(super) const MAX_ENTITY_SEARCH_LIMIT: u32 = 20;

/// The entity kinds `info_entity_search` accepts (case-insensitive).
pub(super) const ENTITY_SEARCH_KINDS: [&str; 3] = ["category", "tag", "narrative"];

/// The number of citations `info_ask` keeps.
pub(super) const MAX_CITATIONS: usize = 12;

/// The compact output ceiling for `info_search` envelopes.
pub const MAX_SEARCH_OUTPUT_CHARS: usize = 5_500;

/// The `memory_find` entry fields exposed to an MCP client.
pub(super) const MEMORY_ENTRY_KEYS: [&str; 14] = [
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
pub(super) const MEMORY_READ_ENTRY_KEYS: [&str; 10] = [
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
pub const INFO_TOOL_NAMES: [&str; 16] = [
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
    "info_entity_search",
    "info_folder_entries",
    "info_view_image",
    "info_subscriptions_list",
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
