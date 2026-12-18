use crate::mcp::{policy_from_flags, McpFlags, McpPolicy};
use clap::{Args, ColorChoice, Parser, Subcommand, ValueEnum};
use inflow_core::{AgentMode, AnswerMode, IwError, SearchMode, StorageMode};
use std::ffi::OsString;
use std::path::PathBuf;

/// Top-level command line.
#[derive(Debug, Parser)]
#[command(
    name = "inflow",
    version,
    about = "Local-first information butler (capture, search, RAG, agent, MCP).",
    color = ColorChoice::Never,
    disable_help_subcommand = true
)]
pub(super) struct Cli {
    /// Data directory (default: $INFOWORLD_DATA_DIR or the per-user data directory)
    #[arg(long, global = true, value_name = "DIR")]
    pub(super) data_dir: Option<PathBuf>,
    /// Emit a stable JSON envelope instead of human-readable text
    #[arg(long, global = true)]
    pub(super) json: bool,
    /// Output language: system, zh-CN, or en (default: INFOWORLD_LANG / POSIX / OS)
    #[arg(long, global = true, value_name = "LOCALE")]
    pub(super) lang: Option<String>,
    #[command(subcommand)]
    pub(super) command: Command,
}

#[derive(Debug, Subcommand)]
pub(super) enum Command {
    /// Capture a local file (managed copy or reference)
    Add(AddArgs),
    /// Capture inline text ('-' reads stdin)
    AddText(AddTextArgs),
    /// Capture an HTTP(S) URL (metadata only, no fetch)
    AddUrl(AddUrlArgs),
    /// Hybrid retrieval (full-text + vector, RRF fused)
    Search(SearchArgs),
    /// Answer a question from local evidence with citations
    Ask(AskArgs),
    /// Show one item by ID
    Show(ShowArgs),
    /// List items newest first
    List(ListArgs),
    /// List durable background jobs
    Jobs(JobsArgs),
    /// Retry a failed or cancelled job
    Retry(JobIdArgs),
    /// Cancel a queued or running job
    Cancel(JobIdArgs),
    /// Run ready jobs in one explicit foreground worker pass
    Process(ProcessArgs),
    #[command(subcommand)]
    /// Inspect or rebuild the structured chunk index
    Index(IndexCommand),
    #[command(subcommand)]
    /// Retrieval/model settings and vector index status
    Rag(RagCommand),
    #[command(subcommand)]
    /// Tool-orchestrated agent (read-only tools by default)
    Agent(AgentCommand),
    #[command(subcommand)]
    /// Persistent memory: status, composition, entries, settings
    Memory(MemoryCommand),
    #[command(subcommand)]
    /// Semantic search over pipeline entities (categories, tags, narratives)
    Entities(EntitiesCommand),
    #[command(subcommand)]
    /// whisper.cpp model acquisition and ASR status
    Models(ModelCommand),
    #[command(subcommand)]
    /// External RSS / Atom / JSON Feed & OPML subscriptions
    Subscription(SubscriptionCommand),
    #[command(subcommand)]
    /// MCP server integration
    Mcp(McpCommand),
    /// Serve Chrome/Firefox Native Messaging stdio framing
    #[command(hide = true)]
    NativeHost(NativeHostArgs),
}

impl Command {
    /// Stable operation label used in the error envelope.
    pub(super) fn operation(&self) -> &'static str {
        match self {
            Self::Add(_) => "add",
            Self::AddText(_) => "add-text",
            Self::AddUrl(_) => "add-url",
            Self::Search(_) => "search",
            Self::Ask(_) => "ask",
            Self::Show(_) => "show",
            Self::List(_) => "list",
            Self::Jobs(_) => "jobs",
            Self::Retry(_) => "retry",
            Self::Cancel(_) => "cancel",
            Self::Process(_) => "process",
            Self::Index(IndexCommand::Status) => "index status",
            Self::Index(IndexCommand::Rebuild) => "index rebuild",
            Self::Index(IndexCommand::Vectors) => "index vectors",
            Self::Index(IndexCommand::Pending(_)) => "index pending",
            Self::Rag(RagCommand::Status) => "rag status",
            Self::Rag(RagCommand::Settings) => "rag settings",
            Self::Rag(RagCommand::Configure(_)) => "rag configure",
            Self::Agent(AgentCommand::Ask(_)) => "agent ask",
            Self::Agent(AgentCommand::Audit(_)) => "agent audit",
            Self::Memory(MemoryCommand::Status) => "memory status",
            Self::Memory(MemoryCommand::Overview(_)) => "memory overview",
            Self::Memory(MemoryCommand::Composition(_)) => "memory composition",
            Self::Memory(MemoryCommand::Completeness(_)) => "memory completeness",
            Self::Memory(MemoryCommand::Demands(_)) => "memory demands",
            Self::Memory(MemoryCommand::Find(_)) => "memory find",
            Self::Memory(MemoryCommand::Read(_)) => "memory read",
            Self::Memory(MemoryCommand::Settings) => "memory settings",
            Self::Memory(MemoryCommand::UpdateSettings(_)) => "memory update-settings",
            Self::Memory(MemoryCommand::Audit(_)) => "memory audit",
            Self::Memory(MemoryCommand::ClearBehavior(_)) => "memory clear-behavior",
            Self::Entities(EntitiesCommand::Search(_)) => "entities search",
            Self::Models(ModelCommand::Status) => "models status",
            Self::Models(ModelCommand::List) => "models list",
            Self::Models(ModelCommand::Download(_)) => "models download",
            Self::Models(ModelCommand::Import(_)) => "models import",
            Self::Models(ModelCommand::Use(_)) => "models use",
            Self::Subscription(SubscriptionCommand::List) => "subscription list",
            Self::Subscription(SubscriptionCommand::Discover(_)) => "subscription discover",
            Self::Subscription(SubscriptionCommand::Test(_)) => "subscription test",
            Self::Subscription(SubscriptionCommand::Add(_)) => "subscription add",
            Self::Subscription(SubscriptionCommand::AddEmail(_)) => "subscription add-email",
            Self::Subscription(SubscriptionCommand::AddWebpage(_)) => "subscription add-webpage",
            Self::Subscription(SubscriptionCommand::AddMaildir(_)) => "subscription add-maildir",
            Self::Subscription(SubscriptionCommand::Sync(_)) => "subscription sync",
            Self::Subscription(SubscriptionCommand::Enable(_)) => "subscription enable",
            Self::Subscription(SubscriptionCommand::Disable(_)) => "subscription disable",
            Self::Subscription(SubscriptionCommand::Remove(_)) => "subscription remove",
            Self::Subscription(SubscriptionCommand::Runs(_)) => "subscription runs",
            Self::Subscription(SubscriptionCommand::ImportOpml(_)) => "subscription import-opml",
            Self::Subscription(SubscriptionCommand::ExportOpml(_)) => "subscription export-opml",
            Self::Subscription(SubscriptionCommand::Digest(digest)) => match digest.command {
                SubscriptionDigestCommand::List => "subscription digest list",
                SubscriptionDigestCommand::Add(_) => "subscription digest add",
                SubscriptionDigestCommand::Run(_) => "subscription digest run",
                SubscriptionDigestCommand::Enable(_) => "subscription digest enable",
                SubscriptionDigestCommand::Disable(_) => "subscription digest disable",
                SubscriptionDigestCommand::Remove(_) => "subscription digest remove",
                SubscriptionDigestCommand::Runs(_) => "subscription digest runs",
            },
            Self::Mcp(McpCommand::Serve(_)) => "mcp serve",
            Self::NativeHost(_) => "native-host",
        }
    }
}

// ----------------------------------------------------------------------
// Leaf argument groups
// ----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum FileMode {
    Managed,
    Reference,
}

impl FileMode {
    pub(super) fn storage_mode(self) -> StorageMode {
        match self {
            Self::Managed => StorageMode::Managed,
            Self::Reference => StorageMode::Reference,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum SearchModeArg {
    Hybrid,
    Fts,
    Vector,
}

impl SearchModeArg {
    pub(super) fn mode(self) -> SearchMode {
        match self {
            Self::Hybrid => SearchMode::Hybrid,
            Self::Fts => SearchMode::Fts,
            Self::Vector => SearchMode::Vector,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum AskModeArg {
    Auto,
    Extractive,
    Llm,
}

impl AskModeArg {
    pub(super) fn mode(self) -> AnswerMode {
        match self {
            Self::Auto => AnswerMode::Auto,
            Self::Extractive => AnswerMode::Extractive,
            Self::Llm => AnswerMode::Llm,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum AgentModeArg {
    Auto,
    Llm,
    Deterministic,
}

impl AgentModeArg {
    pub(super) fn mode(self) -> AgentMode {
        match self {
            Self::Auto => AgentMode::Auto,
            Self::Llm => AgentMode::Llm,
            Self::Deterministic => AgentMode::Deterministic,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum EmbeddingProviderArg {
    #[value(name = "local_hashing")]
    LocalHashing,
    #[value(name = "builtin_onnx")]
    BuiltinOnnx,
    #[value(name = "openai_compatible")]
    OpenAiCompatible,
    #[value(name = "ollama")]
    Ollama,
}

impl EmbeddingProviderArg {
    pub(super) fn wire(self) -> &'static str {
        match self {
            Self::LocalHashing => "local_hashing",
            Self::BuiltinOnnx => "builtin_onnx",
            Self::OpenAiCompatible => "openai_compatible",
            Self::Ollama => "ollama",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum EmbeddingDeviceArg {
    Auto,
    Cpu,
}

impl EmbeddingDeviceArg {
    pub(super) fn wire(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "cpu",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum LlmProviderArg {
    None,
    #[value(name = "opencode_go")]
    OpencodeGo,
    #[value(name = "openai_compatible")]
    OpenAiCompatible,
    #[value(name = "ollama")]
    Ollama,
}

impl LlmProviderArg {
    pub(super) fn wire(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::OpencodeGo => "opencode_go",
            Self::OpenAiCompatible => "openai_compatible",
            Self::Ollama => "ollama",
        }
    }
}

#[derive(Debug, Args)]
pub(super) struct AddArgs {
    /// File to capture
    pub(super) path: String,
    /// managed copies bytes into the object store; reference keeps the path
    #[arg(long, value_enum, default_value = "managed")]
    pub(super) mode: FileMode,
    #[arg(long)]
    pub(super) title: Option<String>,
    #[arg(long = "type", value_name = "TYPE")]
    pub(super) item_type: Option<String>,
    #[arg(long)]
    pub(super) security_level: Option<String>,
    /// cloud_allowed (default for normal) or local_only; private always stays local_only
    #[arg(long)]
    pub(super) cloud_policy: Option<String>,
    #[arg(long)]
    pub(super) source_app: Option<String>,
}

#[derive(Debug, Args)]
pub(super) struct AddTextArgs {
    /// Text to store (use '-' to read stdin)
    pub(super) text: String,
    #[arg(long)]
    pub(super) title: Option<String>,
    #[arg(long = "type", value_name = "TYPE")]
    pub(super) item_type: Option<String>,
    #[arg(long)]
    pub(super) security_level: Option<String>,
    /// cloud_allowed (default for normal) or local_only; private always stays local_only
    #[arg(long)]
    pub(super) cloud_policy: Option<String>,
    #[arg(long)]
    pub(super) source_app: Option<String>,
}

#[derive(Debug, Args)]
pub(super) struct AddUrlArgs {
    pub(super) url: String,
    #[arg(long)]
    pub(super) title: Option<String>,
    #[arg(long)]
    pub(super) security_level: Option<String>,
    /// cloud_allowed (default for normal) or local_only; private always stays local_only
    #[arg(long)]
    pub(super) cloud_policy: Option<String>,
    #[arg(long)]
    pub(super) source_app: Option<String>,
}

#[derive(Debug, Args)]
pub(super) struct SearchArgs {
    pub(super) query: String,
    #[arg(long, allow_negative_numbers = true, default_value_t = 20)]
    pub(super) limit: i64,
    #[arg(long, value_enum, default_value = "hybrid")]
    pub(super) mode: SearchModeArg,
    #[arg(long = "type", value_name = "TYPE")]
    pub(super) item_type: Option<String>,
    #[arg(long)]
    pub(super) category: Option<String>,
    /// Require this tag (repeatable)
    #[arg(long = "tag")]
    pub(super) tags: Vec<String>,
    #[arg(long)]
    pub(super) updated_after: Option<String>,
    #[arg(long)]
    pub(super) updated_before: Option<String>,
    #[arg(long)]
    pub(super) security_level: Option<String>,
}

#[derive(Debug, Args)]
pub(super) struct AskArgs {
    pub(super) question: String,
    #[arg(long, allow_negative_numbers = true, default_value_t = 8)]
    pub(super) limit: i64,
    /// auto uses the configured chat model, otherwise extracts quotes
    #[arg(long, value_enum, default_value = "auto")]
    pub(super) mode: AskModeArg,
    #[arg(long = "type", value_name = "TYPE")]
    pub(super) item_type: Option<String>,
    #[arg(long)]
    pub(super) category: Option<String>,
    #[arg(long = "tag")]
    pub(super) tags: Vec<String>,
    #[arg(long)]
    pub(super) updated_after: Option<String>,
    #[arg(long)]
    pub(super) updated_before: Option<String>,
    #[arg(long)]
    pub(super) security_level: Option<String>,
}

#[derive(Debug, Args)]
pub(super) struct ShowArgs {
    pub(super) item_id: String,
    #[arg(long)]
    pub(super) include_deleted: bool,
}

#[derive(Debug, Args)]
pub(super) struct ListArgs {
    #[arg(long, allow_negative_numbers = true, default_value_t = 50)]
    pub(super) limit: i64,
    #[arg(long, allow_negative_numbers = true, default_value_t = 0)]
    pub(super) offset: i64,
    #[arg(long = "type", value_name = "TYPE")]
    pub(super) item_type: Option<String>,
    #[arg(long)]
    pub(super) security_level: Option<String>,
    #[arg(long)]
    pub(super) include_deleted: bool,
}

#[derive(Debug, Args)]
pub(super) struct JobsArgs {
    #[arg(long)]
    pub(super) status: Option<String>,
    #[arg(long)]
    pub(super) item_id: Option<String>,
    #[arg(long, allow_negative_numbers = true, default_value_t = 100)]
    pub(super) limit: i64,
    #[arg(long, allow_negative_numbers = true, default_value_t = 0)]
    pub(super) offset: i64,
}

#[derive(Debug, Args)]
pub(super) struct JobIdArgs {
    pub(super) job_id: String,
}

#[derive(Debug, Args)]
pub(super) struct ProcessArgs {
    #[arg(long, allow_negative_numbers = true)]
    pub(super) max_jobs: Option<i64>,
}

#[derive(Debug, Subcommand)]
pub(super) enum IndexCommand {
    /// Show the active index generation and counts
    Status,
    /// Rebuild chunks from every canonical document
    Rebuild,
    /// Rebuild the embedding/vector index
    Vectors,
    /// Embed items whose chunks have no vector yet
    Pending(IndexPendingArgs),
}

#[derive(Debug, Args)]
pub(super) struct IndexPendingArgs {
    #[arg(long, allow_negative_numbers = true, default_value_t = 100)]
    pub(super) limit: i64,
}

#[derive(Debug, Subcommand)]
pub(super) enum RagCommand {
    /// Show providers, vector generation and index state
    Status,
    /// Print persisted RAG settings
    Settings,
    /// Update embedding/LLM provider settings
    Configure(RagConfigureArgs),
}

#[derive(Debug, Args)]
pub(super) struct RagConfigureArgs {
    #[arg(long, value_enum)]
    pub(super) embedding_provider: Option<EmbeddingProviderArg>,
    #[arg(long)]
    pub(super) embedding_model: Option<String>,
    #[arg(long, allow_negative_numbers = true)]
    pub(super) embedding_dimensions: Option<i64>,
    #[arg(long)]
    pub(super) embedding_base_url: Option<String>,
    /// Name of an environment variable holding the API key
    #[arg(long)]
    pub(super) embedding_api_key_env: Option<String>,
    /// Built-in ONNX inference device: automatic (GPU first) or CPU only
    #[arg(long, value_enum)]
    pub(super) embedding_device: Option<EmbeddingDeviceArg>,
    #[arg(long, value_enum)]
    pub(super) llm_provider: Option<LlmProviderArg>,
    #[arg(long)]
    pub(super) llm_model: Option<String>,
    #[arg(long)]
    pub(super) llm_base_url: Option<String>,
    #[arg(long)]
    pub(super) llm_api_key_env: Option<String>,
    #[arg(long, allow_negative_numbers = true)]
    pub(super) llm_temperature: Option<f64>,
    #[arg(long, allow_negative_numbers = true)]
    pub(super) llm_max_tokens: Option<i64>,
}

#[derive(Debug, Subcommand)]
pub(super) enum AgentCommand {
    /// Orchestrate tools to answer a question
    Ask(AgentAskArgs),
    /// Show recent agent tool invocations
    Audit(AgentAuditArgs),
}

#[derive(Debug, Args)]
pub(super) struct AgentAskArgs {
    pub(super) question: String,
    #[arg(long, allow_negative_numbers = true, default_value_t = 8)]
    pub(super) limit: i64,
    /// auto uses the chat model when configured, otherwise a fixed plan
    #[arg(long, value_enum, default_value = "auto")]
    pub(super) mode: AgentModeArg,
    #[arg(long)]
    pub(super) session_id: Option<String>,
}

#[derive(Debug, Args)]
pub(super) struct AgentAuditArgs {
    #[arg(long)]
    pub(super) session_id: Option<String>,
    #[arg(long, allow_negative_numbers = true, default_value_t = 50)]
    pub(super) limit: i64,
}

#[derive(Debug, Subcommand)]
pub(super) enum MemoryCommand {
    /// Show collection, outbox, snapshot and count status
    Status,
    /// Composition, completeness and demand summary
    Overview(MemoryOverviewArgs),
    /// Item/asset/byte composition by dimension
    Composition(MemoryCompositionArgs),
    /// Capability completeness and coverage
    Completeness(MemoryCompletenessArgs),
    /// 7/30/90-day demand windows
    Demands(MemoryDemandsArgs),
    /// Literal search over semantic memory entries
    Find(MemoryFindArgs),
    /// Read one entry revision by its opaque ref
    Read(MemoryReadArgs),
    /// Print persisted memory settings
    Settings,
    /// Merge memory settings (collection, query text, half life)
    UpdateSettings(MemoryUpdateSettingsArgs),
    /// Show recent memory lifecycle audit rows
    Audit(MemoryAuditArgs),
    /// Clear all behaviour history and its derived demands (irreversible)
    ClearBehavior(MemoryClearBehaviorArgs),
}

#[derive(Debug, Args)]
pub(super) struct MemoryOverviewArgs {
    /// Compute from authoritative tables instead of a stored snapshot
    #[arg(long)]
    pub(super) live: bool,
}

#[derive(Debug, Args)]
pub(super) struct MemoryCompositionArgs {
    #[arg(long, default_value = "primary_type")]
    pub(super) dimension: String,
}

#[derive(Debug, Args)]
pub(super) struct MemoryCompletenessArgs {
    #[arg(long, allow_negative_numbers = true, default_value_t = 200)]
    pub(super) limit: i64,
}

#[derive(Debug, Args)]
pub(super) struct MemoryDemandsArgs {
    #[arg(long, allow_negative_numbers = true, default_value_t = 50)]
    pub(super) limit: i64,
}

#[derive(Debug, Args)]
pub(super) struct MemoryFindArgs {
    pub(super) query: String,
    #[arg(long)]
    pub(super) kind: Option<String>,
    #[arg(long)]
    pub(super) status: Option<String>,
    #[arg(long, allow_negative_numbers = true, default_value_t = 20)]
    pub(super) limit: i64,
}

#[derive(Debug, Args)]
pub(super) struct MemoryReadArgs {
    #[arg(value_name = "REF")]
    pub(super) reference: String,
    #[arg(long, allow_negative_numbers = true, default_value_t = 0)]
    pub(super) offset: i64,
    #[arg(long, allow_negative_numbers = true, default_value_t = 2000)]
    pub(super) limit: i64,
}

#[derive(Debug, Args)]
pub(super) struct MemoryUpdateSettingsArgs {
    /// Start collecting behaviour evidence for demand learning
    #[arg(long, conflicts_with = "disable_collection")]
    pub(super) enable_collection: bool,
    /// Stop collecting behaviour evidence
    #[arg(long, conflicts_with = "enable_collection")]
    pub(super) disable_collection: bool,
    /// Also persist raw query text (private, local only)
    #[arg(long, conflicts_with = "no_store_query_text")]
    pub(super) store_query_text: bool,
    /// Drop raw query text from behaviour evidence
    #[arg(long, conflicts_with = "store_query_text")]
    pub(super) no_store_query_text: bool,
    /// Decay half life in days for demand scoring
    #[arg(long, allow_negative_numbers = true)]
    pub(super) half_life_days: Option<i64>,
}

#[derive(Debug, Args)]
pub(super) struct MemoryAuditArgs {
    #[arg(long, allow_negative_numbers = true, default_value_t = 50)]
    pub(super) limit: i64,
}

#[derive(Debug, Args)]
pub(super) struct MemoryClearBehaviorArgs {
    /// One-time token issued by a previous run without --confirm
    #[arg(long, value_name = "TOKEN")]
    pub(super) confirm: Option<String>,
}

#[derive(Debug, Subcommand)]
pub(super) enum EntitiesCommand {
    /// Semantically search categories, tags or narratives
    Search(EntitiesSearchArgs),
}

#[derive(Debug, Args)]
pub(super) struct EntitiesSearchArgs {
    /// Query text embedded and compared with the entity vectors
    #[arg(long)]
    pub(super) query: String,
    /// Entity kind: category, tag or narrative
    #[arg(long)]
    pub(super) kind: String,
    #[arg(long, allow_negative_numbers = true, default_value_t = 10)]
    pub(super) limit: i64,
}

#[derive(Debug, Subcommand)]
pub(super) enum ModelCommand {
    /// Show the configured whisper model and current ASR availability
    Status,
    /// List the fixed whisper.cpp download catalog
    List,
    /// Download a fixed whisper.cpp model (SHA1 verified, resumable) and select it
    Download(ModelDownloadArgs),
    /// Import a local ggml file into the managed model directory and select it
    Import(ModelImportArgs),
    /// Select an existing local ggml model file for ASR
    Use(ModelUseArgs),
}

#[derive(Debug, Args)]
pub(super) struct ModelDownloadArgs {
    /// Catalog profile id: tiny, base, small, medium, large-v3, large-v3-turbo or large-v3-turbo-q5_0
    pub(super) profile: String,
}

#[derive(Debug, Args)]
pub(super) struct ModelImportArgs {
    /// Local ggml `.bin` file to copy into the managed model directory
    pub(super) path: String,
}

#[derive(Debug, Args)]
pub(super) struct ModelUseArgs {
    /// Existing local ggml model file (not copied)
    pub(super) path: String,
}

#[derive(Debug, Subcommand)]
pub(super) enum SubscriptionCommand {
    /// List configured subscriptions
    List,
    /// Discover candidate feeds from a website or feed URL
    Discover(SubscriptionDiscoverArgs),
    /// Probe connectivity and credentials for a feed URL
    Test(SubscriptionTestArgs),
    /// Add a feed subscription (alias: add-feed)
    #[command(alias = "add-feed")]
    Add(Box<SubscriptionAddArgs>),
    /// Add a read-only IMAP email subscription (app password / auth code; no OAuth2)
    AddEmail(Box<SubscriptionAddEmailArgs>),
    /// Add a webpage change-monitoring subscription (URL + optional CSS selectors)
    AddWebpage(Box<SubscriptionAddWebpageArgs>),
    /// Add a strictly read-only local Maildir / `.eml` directory subscription
    AddMaildir(Box<SubscriptionAddMaildirArgs>),
    /// Trigger an immediate sync for one or all subscriptions
    Sync(SubscriptionSyncArgs),
    /// Enable / resume scheduled syncing for a subscription (alias: resume)
    #[command(alias = "resume")]
    Enable(SubscriptionIdArgs),
    /// Pause / disable scheduled syncing for a subscription (alias: pause)
    #[command(alias = "pause")]
    Disable(SubscriptionIdArgs),
    /// Remove a subscription (optionally soft-delete exclusive ingested items)
    #[command(alias = "delete")]
    Remove(SubscriptionRemoveArgs),
    /// List recent synchronization runs for a subscription
    Runs(SubscriptionRunsArgs),
    /// Import feeds from an OPML XML file ('-' reads stdin)
    ImportOpml(SubscriptionImportOpmlArgs),
    /// Export configured subscriptions as OPML 2.0 XML
    ExportOpml(SubscriptionExportOpmlArgs),
    /// Manage AI periodic subscription digests
    Digest(SubscriptionDigestArgs),
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionAuthArgs {
    /// Optional custom HTTP header name when using Bearer auth
    #[arg(long, value_name = "HEADER")]
    pub(super) header_name: Option<String>,
    /// Environment variable holding an HTTP Bearer / API token
    #[arg(long, value_name = "VAR")]
    pub(super) token_env: Option<String>,
    /// Read HTTP Bearer / API token from stdin
    #[arg(long)]
    pub(super) token_stdin: bool,
    /// Username for HTTP Basic authentication
    #[arg(long, value_name = "USER")]
    pub(super) username: Option<String>,
    /// Environment variable holding HTTP Basic password
    #[arg(long, value_name = "VAR")]
    pub(super) password_env: Option<String>,
    /// Read HTTP Basic password from stdin
    #[arg(long)]
    pub(super) password_stdin: bool,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionDiscoverArgs {
    /// Website or direct feed URL to inspect
    pub(super) url: String,
    /// Allow private / LAN hosts (still blocks cloud metadata endpoints)
    #[arg(long)]
    pub(super) allow_private_network: bool,
    #[command(flatten)]
    pub(super) auth: SubscriptionAuthArgs,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionTestArgs {
    /// Target URL or local Maildir directory path to probe
    pub(super) url: String,
    /// Subscription connector kind: rss_atom, json_feed, web_page, or local_maildir
    #[arg(long, default_value = "rss_atom")]
    pub(super) kind: String,
    /// Content extraction strategy for feeds: feed_content or full_article
    #[arg(long, default_value = "feed_content")]
    pub(super) content_mode: String,
    /// Optional CSS selector when testing `--kind web_page`
    #[arg(long)]
    pub(super) selector: Option<String>,
    /// Allow private / LAN hosts (still blocks cloud metadata endpoints)
    #[arg(long)]
    pub(super) allow_private_network: bool,
    #[command(flatten)]
    pub(super) auth: SubscriptionAuthArgs,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionAddArgs {
    /// Direct feed URL
    pub(super) url: String,
    /// Display name (defaults to the URL host)
    #[arg(long)]
    pub(super) name: Option<String>,
    /// Subscription connector kind: rss_atom or json_feed
    #[arg(long, default_value = "rss_atom")]
    pub(super) kind: String,
    /// Content extraction strategy: feed_content or full_article
    #[arg(long, default_value = "feed_content")]
    pub(super) content_mode: String,
    /// Allow private / LAN hosts (still blocks cloud metadata endpoints)
    #[arg(long)]
    pub(super) allow_private_network: bool,
    /// Poll interval in seconds (minimum 300)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) poll_interval: Option<i64>,
    /// Maximum new items ingested per sync (1-200)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) max_items: Option<i64>,
    /// Item security level override (normal or private; private forces local_only)
    #[arg(long)]
    pub(super) security_level: Option<String>,
    /// Item cloud policy override (cloud_allowed or local_only)
    #[arg(long)]
    pub(super) cloud_policy: Option<String>,
    /// Automatic pipeline policy: follow_global, local_only or always
    #[arg(long)]
    pub(super) auto_pipeline: Option<String>,
    /// Default category assigned to ingested items
    #[arg(long)]
    pub(super) category: Option<String>,
    /// Default tag assigned to ingested items (repeatable)
    #[arg(long = "tag", value_name = "TAG")]
    pub(super) tags: Vec<String>,
    /// Include keyword filter (repeatable; item ingested only if any matches)
    #[arg(long = "include-keyword", value_name = "KEYWORD")]
    pub(super) include_keywords: Vec<String>,
    /// Exclude keyword filter (repeatable; matching items skipped)
    #[arg(long = "exclude-keyword", value_name = "KEYWORD")]
    pub(super) exclude_keywords: Vec<String>,
    /// Create in paused state without scheduling background syncs
    #[arg(long)]
    pub(super) disabled: bool,
    /// Run one initial sync immediately after creation
    #[arg(long)]
    pub(super) sync_now: bool,
    #[command(flatten)]
    pub(super) auth: SubscriptionAuthArgs,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionAddEmailArgs {
    /// Built-in IMAP provider preset (qq, exmail, 163, 126, icloud, gmail, fastmail)
    #[arg(long)]
    pub(super) preset: Option<String>,
    /// IMAP server host (optional when --preset supplies it)
    #[arg(long)]
    pub(super) host: Option<String>,
    /// IMAP server port (defaults to preset or 993)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) port: Option<i64>,
    /// Transport security mode: tls, start_tls, or plaintext_local_only
    #[arg(long)]
    pub(super) security: Option<String>,
    /// IMAP login username / email address
    #[arg(long, value_name = "USER")]
    pub(super) username: String,
    /// Environment variable holding IMAP app password / authorization code
    #[arg(long, value_name = "VAR")]
    pub(super) password_env: Option<String>,
    /// Read IMAP app password / authorization code from stdin
    #[arg(long)]
    pub(super) password_stdin: bool,
    /// Display name (defaults to "<username> (<host>)")
    #[arg(long)]
    pub(super) name: Option<String>,
    /// Mailbox folder to monitor (repeatable; defaults to INBOX)
    #[arg(long = "mailbox", value_name = "FOLDER")]
    pub(super) mailboxes: Vec<String>,
    /// Initial lookback window in days (1-365, default 7)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) lookback_days: Option<i64>,
    /// Initial max messages ingested on first sync (1-200, default 30)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) initial_max_items: Option<i64>,
    /// Safe attachment handling policy: ignore or save_documents
    #[arg(long, default_value = "ignore")]
    pub(super) attachment_policy: String,
    /// Also save inline image parts when attachment-policy=save_documents
    #[arg(long)]
    pub(super) save_inline_images: bool,
    /// Do not skip Auto-Submitted / auto-reply messages
    #[arg(long)]
    pub(super) no_skip_auto_submitted: bool,
    /// Send read-only IMAP ID command after LOGIN (required by 163 / 126)
    #[arg(long)]
    pub(super) send_imap_id: bool,
    /// Allow private / LAN hosts (still blocks cloud metadata endpoints)
    #[arg(long)]
    pub(super) allow_private_network: bool,
    /// Allowed sender filter (repeatable; email or @domain)
    #[arg(long = "allow-sender", value_name = "SENDER")]
    pub(super) allowed_senders: Vec<String>,
    /// Blocked sender filter (repeatable; email or @domain)
    #[arg(long = "block-sender", value_name = "SENDER")]
    pub(super) blocked_senders: Vec<String>,
    /// Include keyword filter (repeatable; item ingested only if any matches)
    #[arg(long = "include-keyword", value_name = "KEYWORD")]
    pub(super) include_keywords: Vec<String>,
    /// Exclude keyword filter (repeatable; matching items skipped)
    #[arg(long = "exclude-keyword", value_name = "KEYWORD")]
    pub(super) exclude_keywords: Vec<String>,
    /// Only ingest emails with a List-Unsubscribe header
    #[arg(long)]
    pub(super) require_list_unsubscribe: bool,
    /// Poll interval in seconds (minimum 300; email default 600)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) poll_interval: Option<i64>,
    /// Maximum new items ingested per sync (1-200)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) max_items: Option<i64>,
    /// Item security level override (normal or private; private forces local_only)
    #[arg(long)]
    pub(super) security_level: Option<String>,
    /// Item cloud policy override (cloud_allowed or local_only)
    #[arg(long)]
    pub(super) cloud_policy: Option<String>,
    /// Automatic pipeline policy: follow_global, local_only or always
    #[arg(long)]
    pub(super) auto_pipeline: Option<String>,
    /// Default category assigned to ingested items
    #[arg(long)]
    pub(super) category: Option<String>,
    /// Default tag assigned to ingested items (repeatable)
    #[arg(long = "tag", value_name = "TAG")]
    pub(super) tags: Vec<String>,
    /// Create in paused state without scheduling background syncs
    #[arg(long)]
    pub(super) disabled: bool,
    /// Run one initial sync immediately after creation
    #[arg(long)]
    pub(super) sync_now: bool,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionAddWebpageArgs {
    /// Monitored HTTP(S) webpage URL
    pub(super) url: String,
    /// Display name (defaults to the URL host)
    #[arg(long)]
    pub(super) name: Option<String>,
    /// Optional CSS selector narrowing the monitored region
    #[arg(long)]
    pub(super) selector: Option<String>,
    /// CSS selector(s) to exclude from extracted content (repeatable)
    #[arg(long = "exclude-selector", value_name = "SELECTOR")]
    pub(super) exclude_selectors: Vec<String>,
    /// Change storage mode: update_in_place or snapshot_per_change
    #[arg(long, default_value = "update_in_place")]
    pub(super) change_mode: String,
    /// Omit the Markdown diff summary block when updates are detected
    #[arg(long)]
    pub(super) no_diff: bool,
    /// Minimum changed non-whitespace characters before recording an update (0-10000, default 20)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) min_change_chars: Option<i64>,
    /// Allow private / LAN hosts (still blocks cloud metadata endpoints)
    #[arg(long)]
    pub(super) allow_private_network: bool,
    /// Include keyword filter (repeatable; item ingested only if any matches)
    #[arg(long = "include-keyword", value_name = "KEYWORD")]
    pub(super) include_keywords: Vec<String>,
    /// Exclude keyword filter (repeatable; matching items skipped)
    #[arg(long = "exclude-keyword", value_name = "KEYWORD")]
    pub(super) exclude_keywords: Vec<String>,
    /// Poll interval in seconds (minimum 300; webpage default 3600)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) poll_interval: Option<i64>,
    /// Item security level override (normal or private; private forces local_only)
    #[arg(long)]
    pub(super) security_level: Option<String>,
    /// Item cloud policy override (cloud_allowed or local_only)
    #[arg(long)]
    pub(super) cloud_policy: Option<String>,
    /// Automatic pipeline policy: follow_global, local_only or always
    #[arg(long)]
    pub(super) auto_pipeline: Option<String>,
    /// Default category assigned to ingested items
    #[arg(long)]
    pub(super) category: Option<String>,
    /// Default tag assigned to ingested items (repeatable)
    #[arg(long = "tag", value_name = "TAG")]
    pub(super) tags: Vec<String>,
    /// Create in paused state without scheduling background syncs
    #[arg(long)]
    pub(super) disabled: bool,
    /// Run one initial sync immediately after creation
    #[arg(long)]
    pub(super) sync_now: bool,
    #[command(flatten)]
    pub(super) auth: SubscriptionAuthArgs,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionAddMaildirArgs {
    /// Absolute path to a local Maildir or `.eml` folder (read-only)
    pub(super) path: String,
    /// Display name (defaults to directory name)
    #[arg(long)]
    pub(super) name: Option<String>,
    /// Only scan the top-level directory / root Maildir without nested folders
    #[arg(long)]
    pub(super) no_subfolders: bool,
    /// Initial lookback window in days (0-3650, default 30; 0 = unlimited)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) lookback_days: Option<i64>,
    /// Initial max messages ingested on first sync (1-200, default 30)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) initial_max_items: Option<i64>,
    /// Safe attachment handling policy: ignore or save_documents
    #[arg(long, default_value = "ignore")]
    pub(super) attachment_policy: String,
    /// Also save inline image parts when attachment-policy=save_documents
    #[arg(long)]
    pub(super) save_inline_images: bool,
    /// Do not skip Auto-Submitted / auto-reply messages
    #[arg(long)]
    pub(super) no_skip_auto_submitted: bool,
    /// Allowed sender filter (repeatable; email or @domain)
    #[arg(long = "allow-sender", value_name = "SENDER")]
    pub(super) allowed_senders: Vec<String>,
    /// Blocked sender filter (repeatable; email or @domain)
    #[arg(long = "block-sender", value_name = "SENDER")]
    pub(super) blocked_senders: Vec<String>,
    /// Include keyword filter (repeatable; item ingested only if any matches)
    #[arg(long = "include-keyword", value_name = "KEYWORD")]
    pub(super) include_keywords: Vec<String>,
    /// Exclude keyword filter (repeatable; matching items skipped)
    #[arg(long = "exclude-keyword", value_name = "KEYWORD")]
    pub(super) exclude_keywords: Vec<String>,
    /// Only ingest emails with a List-Unsubscribe header
    #[arg(long)]
    pub(super) require_list_unsubscribe: bool,
    /// Poll interval in seconds (minimum 300; maildir default 600)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) poll_interval: Option<i64>,
    /// Maximum new items ingested per sync (1-200)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) max_items: Option<i64>,
    /// Item security level override (normal or private; private forces local_only)
    #[arg(long)]
    pub(super) security_level: Option<String>,
    /// Item cloud policy override (cloud_allowed or local_only)
    #[arg(long)]
    pub(super) cloud_policy: Option<String>,
    /// Automatic pipeline policy: follow_global, local_only or always
    #[arg(long)]
    pub(super) auto_pipeline: Option<String>,
    /// Default category assigned to ingested items
    #[arg(long)]
    pub(super) category: Option<String>,
    /// Default tag assigned to ingested items (repeatable)
    #[arg(long = "tag", value_name = "TAG")]
    pub(super) tags: Vec<String>,
    /// Create in paused state without scheduling background syncs
    #[arg(long)]
    pub(super) disabled: bool,
    /// Run one initial sync immediately after creation
    #[arg(long)]
    pub(super) sync_now: bool,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionSyncArgs {
    /// Subscription ID to sync immediately (omit when passing --all)
    pub(super) id: Option<String>,
    /// Sync every enabled subscription
    #[arg(long)]
    pub(super) all: bool,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionIdArgs {
    /// Subscription ID
    pub(super) id: String,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionRemoveArgs {
    /// Subscription ID
    pub(super) id: String,
    /// Soft-delete items ingested exclusively by this subscription
    #[arg(long)]
    pub(super) delete_items: bool,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionRunsArgs {
    /// Subscription ID
    pub(super) id: String,
    /// Maximum number of run records to return
    #[arg(long, allow_negative_numbers = true)]
    pub(super) limit: Option<i64>,
    /// Pagination offset
    #[arg(long, allow_negative_numbers = true)]
    pub(super) offset: Option<i64>,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionImportOpmlArgs {
    /// Path to an OPML 1.0/2.0 XML file ('-' reads stdin)
    pub(super) path: String,
    /// Allow private / LAN hosts on imported feeds (still blocks metadata endpoints)
    #[arg(long)]
    pub(super) allow_private_network: bool,
    /// Content extraction strategy: feed_content or full_article
    #[arg(long)]
    pub(super) content_mode: Option<String>,
    /// Poll interval in seconds for imported subscriptions
    #[arg(long, allow_negative_numbers = true)]
    pub(super) poll_interval: Option<i64>,
    /// Security level for imported subscriptions (normal or private)
    #[arg(long)]
    pub(super) security_level: Option<String>,
    /// Cloud policy for imported subscriptions (cloud_allowed or local_only)
    #[arg(long)]
    pub(super) cloud_policy: Option<String>,
    /// Auto pipeline mode: follow_global, local_only or always
    #[arg(long)]
    pub(super) auto_pipeline: Option<String>,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionExportOpmlArgs {
    /// Optional destination path for OPML 2.0 XML output
    #[arg(long, short = 'o', value_name = "PATH")]
    pub(super) output: Option<String>,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionDigestArgs {
    #[command(subcommand)]
    pub(super) command: SubscriptionDigestCommand,
}

#[derive(Debug, Subcommand)]
pub(super) enum SubscriptionDigestCommand {
    /// List configured periodic subscription digests
    List,
    /// Create a scheduled AI / extractive subscription digest
    Add(Box<SubscriptionDigestAddArgs>),
    /// Trigger immediate generation for a digest schedule
    Run(SubscriptionDigestRunArgs),
    /// Enable / resume scheduled execution for a digest (alias: resume)
    #[command(alias = "resume")]
    Enable(SubscriptionIdArgs),
    /// Pause / disable scheduled execution for a digest (alias: pause)
    #[command(alias = "pause")]
    Disable(SubscriptionIdArgs),
    /// Remove a digest schedule (optionally soft-delete generated digest notes)
    #[command(alias = "delete")]
    Remove(SubscriptionDigestRemoveArgs),
    /// List recent execution history rows for a digest
    Runs(SubscriptionDigestRunsArgs),
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionDigestAddArgs {
    /// Display name for this digest schedule
    #[arg(long)]
    pub(super) name: String,
    /// Subscription scope kind: all, subscriptions, category or tag
    #[arg(long, default_value = "all")]
    pub(super) scope: String,
    /// Target subscription ID when --scope=subscriptions (repeatable)
    #[arg(long = "subscription-id", value_name = "ID")]
    pub(super) subscription_ids: Vec<String>,
    /// Target category or tag value when --scope=category or --scope=tag
    #[arg(long, value_name = "VALUE")]
    pub(super) scope_value: Option<String>,
    /// Digest cadence: daily or weekly
    #[arg(long, default_value = "daily")]
    pub(super) cadence: String,
    /// Local schedule hour (0-23, default 9)
    #[arg(long)]
    pub(super) hour: Option<u8>,
    /// Local schedule minute (0-59, default 0)
    #[arg(long)]
    pub(super) minute: Option<u8>,
    /// ISO weekday (1=Mon..7=Sun, default 1 for weekly digests)
    #[arg(long)]
    pub(super) weekday: Option<u8>,
    /// UTC timezone offset in minutes (-720..=840, default 480)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) tz_offset: Option<i32>,
    /// Maximum source items summarized per run (1-100, default 30)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) max_items: Option<i64>,
    /// Still generate a digest note even if the window contains zero new items
    #[arg(long)]
    pub(super) no_skip_empty: bool,
    /// Custom editorial focus prompt appended to the structured request
    #[arg(long)]
    pub(super) prompt: Option<String>,
    /// Output security level: normal or private (private forces local_only)
    #[arg(long)]
    pub(super) security_level: Option<String>,
    /// Output cloud policy: cloud_allowed or local_only
    #[arg(long)]
    pub(super) cloud_policy: Option<String>,
    /// Default category assigned to generated digest note items
    #[arg(long)]
    pub(super) category: Option<String>,
    /// Tag assigned to generated digest note items (repeatable)
    #[arg(long = "tag", value_name = "TAG")]
    pub(super) tags: Vec<String>,
    /// Create in paused state without scheduling automatic runs
    #[arg(long)]
    pub(super) disabled: bool,
    /// Run one digest generation immediately after creation
    #[arg(long)]
    pub(super) run_now: bool,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionDigestRunArgs {
    /// Digest ID
    pub(super) id: String,
    /// Override incremental window with a lookback window in hours (1-336)
    #[arg(long, allow_negative_numbers = true)]
    pub(super) lookback_hours: Option<i64>,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionDigestRemoveArgs {
    /// Digest ID
    pub(super) id: String,
    /// Soft-delete digest note items created by this digest schedule
    #[arg(long)]
    pub(super) delete_generated_items: bool,
}

#[derive(Debug, Args)]
pub(super) struct SubscriptionDigestRunsArgs {
    /// Digest ID
    pub(super) id: String,
    /// Maximum number of run records to return
    #[arg(long, allow_negative_numbers = true)]
    pub(super) limit: Option<i64>,
    /// Pagination offset
    #[arg(long, allow_negative_numbers = true)]
    pub(super) offset: Option<i64>,
}

#[derive(Debug, Subcommand)]
pub(super) enum McpCommand {
    /// Serve info tools over MCP stdio (wired in the M7 T2 batch)
    Serve(McpServeArgs),
}

#[derive(Debug, Args)]
pub(super) struct McpServeArgs {
    /// Use the stdio transport (required)
    #[arg(long, required = true)]
    pub(super) stdio: bool,
    /// Allow info_capture and info_update; writes are denied by default
    #[arg(long)]
    pub(super) allow_write: bool,
    /// Allow info_ask; denied by default
    #[arg(long)]
    pub(super) allow_ask: bool,
    /// Allow info_ask to use the configured chat model
    #[arg(long)]
    pub(super) allow_llm: bool,
    /// Disable read tools (read access is allowed by default)
    #[arg(long)]
    pub(super) no_read: bool,
    /// Grant the memory:read scope
    #[arg(long)]
    pub(super) allow_memory_read: bool,
    /// Grant the memory:write scope (no write tool in this release)
    #[arg(long)]
    pub(super) allow_memory_write: bool,
    /// Maximum serialized tool response size in characters
    #[arg(long, allow_negative_numbers = true, default_value_t = 16000)]
    pub(super) max_output_chars: u32,
}

impl McpServeArgs {
    /// The raw switches before environment-variable grants are merged.
    pub(super) fn flags(&self) -> McpFlags {
        McpFlags {
            allow_read: !self.no_read,
            allow_write: self.allow_write,
            allow_ask: self.allow_ask,
            allow_llm: self.allow_llm,
            allow_memory_read: self.allow_memory_read,
            allow_memory_write: self.allow_memory_write,
            max_output_chars: self.max_output_chars,
        }
    }

    /// Merge the flags with the legacy `INFOWORLD_MCP_ALLOW_*` variables.
    pub(super) fn policy(&self) -> Result<McpPolicy, IwError> {
        policy_from_flags(&self.flags(), |name| std::env::var(name).ok())
    }
}

#[derive(Debug, Args)]
pub(super) struct NativeHostArgs {
    /// Browser-supplied extension origin, manifest path, or parent window args
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
    pub(super) _args: Vec<OsString>,
}
