//! clap command tree, dispatch and human/JSON presentation for `iw-cli`.
//!
//! The command names, argument shapes, defaults and exit codes follow the
//! legacy Python `infoworld` CLI (minus the removed `core serve|status|stop`
//! group). Every business operation is delegated to [`IwCore`]; this module
//! owns only parsing, wire-envelope presentation and process exit mapping.
//!
//! `--data-dir DIR` and `--json` are global arguments, so both
//! `infoworld --data-dir X --json list` and `infoworld list --data-dir X
//! --json` are accepted exactly like argparse's root/leaf defaults.
//!
//! Exit codes: `0` success, `1` internal/storage/filesystem failure, `2` usage
//! error, `3` not found, `4` invalid input, `5` policy refusal.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;

use chrono::{DateTime, SecondsFormat, Utc};
use clap::error::ErrorKind;
use clap::{Args, ColorChoice, Parser, Subcommand, ValueEnum};
use iw_core::dto::{
    CaptureFileInput, CaptureTextInput, CaptureUrlInput, LibraryItem, WhisperModelOrigin,
    WhisperModelProfileInfo, WhisperModelStatus,
};
use iw_core::{AgentMode, AnswerMode, ErrorCode, IwCore, IwError, SearchFilters, SearchMode};
use iw_domain::enums::{CloudPolicy, ItemType, SecurityLevel, StorageMode};
use iw_jobs::models::Job;
use serde_json::{json, Map, Value};

use crate::contracts::{
    exit_code_for, failure_envelope, generic_failure_envelope, pending_job_hint, success_envelope,
    ExitCode,
};
use crate::mcp::{policy_from_flags, McpFlags, McpPolicy};

/// Top-level command line.
#[derive(Debug, Parser)]
#[command(
    name = "infoworld",
    version,
    about = "Local-first information butler (capture, search, RAG, agent, MCP).",
    color = ColorChoice::Never,
    disable_help_subcommand = true
)]
struct Cli {
    /// Data directory (default: $INFOWORLD_DATA_DIR or the per-user data directory)
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    /// Emit a stable JSON envelope instead of human-readable text
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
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
    /// whisper.cpp model acquisition and ASR status
    Models(ModelCommand),
    #[command(subcommand)]
    /// MCP server integration
    Mcp(McpCommand),
}

impl Command {
    /// Stable operation label used in the error envelope.
    fn operation(&self) -> &'static str {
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
            Self::Models(ModelCommand::Status) => "models status",
            Self::Models(ModelCommand::List) => "models list",
            Self::Models(ModelCommand::Download(_)) => "models download",
            Self::Models(ModelCommand::Import(_)) => "models import",
            Self::Models(ModelCommand::Use(_)) => "models use",
            Self::Mcp(McpCommand::Serve(_)) => "mcp serve",
        }
    }
}

// ----------------------------------------------------------------------
// Leaf argument groups
// ----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum FileMode {
    Managed,
    Reference,
}

impl FileMode {
    fn storage_mode(self) -> StorageMode {
        match self {
            Self::Managed => StorageMode::Managed,
            Self::Reference => StorageMode::Reference,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum SearchModeArg {
    Hybrid,
    Fts,
    Vector,
}

impl SearchModeArg {
    fn mode(self) -> SearchMode {
        match self {
            Self::Hybrid => SearchMode::Hybrid,
            Self::Fts => SearchMode::Fts,
            Self::Vector => SearchMode::Vector,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum AskModeArg {
    Auto,
    Extractive,
    Llm,
}

impl AskModeArg {
    fn mode(self) -> AnswerMode {
        match self {
            Self::Auto => AnswerMode::Auto,
            Self::Extractive => AnswerMode::Extractive,
            Self::Llm => AnswerMode::Llm,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum AgentModeArg {
    Auto,
    Llm,
    Deterministic,
}

impl AgentModeArg {
    fn mode(self) -> AgentMode {
        match self {
            Self::Auto => AgentMode::Auto,
            Self::Llm => AgentMode::Llm,
            Self::Deterministic => AgentMode::Deterministic,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum EmbeddingProviderArg {
    #[value(name = "local_hashing")]
    LocalHashing,
    #[value(name = "openai_compatible")]
    OpenAiCompatible,
    #[value(name = "ollama")]
    Ollama,
}

impl EmbeddingProviderArg {
    fn wire(self) -> &'static str {
        match self {
            Self::LocalHashing => "local_hashing",
            Self::OpenAiCompatible => "openai_compatible",
            Self::Ollama => "ollama",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum LlmProviderArg {
    None,
    #[value(name = "opencode_go")]
    OpencodeGo,
    #[value(name = "openai_compatible")]
    OpenAiCompatible,
    #[value(name = "ollama")]
    Ollama,
}

impl LlmProviderArg {
    fn wire(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::OpencodeGo => "opencode_go",
            Self::OpenAiCompatible => "openai_compatible",
            Self::Ollama => "ollama",
        }
    }
}

#[derive(Debug, Args)]
struct AddArgs {
    /// File to capture
    path: String,
    /// managed copies bytes into the object store; reference keeps the path
    #[arg(long, value_enum, default_value = "managed")]
    mode: FileMode,
    #[arg(long)]
    title: Option<String>,
    #[arg(long = "type", value_name = "TYPE")]
    item_type: Option<String>,
    #[arg(long)]
    security_level: Option<String>,
    /// local_only (default) or cloud_allowed; cloud_allowed lets remote models use it
    #[arg(long)]
    cloud_policy: Option<String>,
    #[arg(long)]
    source_app: Option<String>,
}

#[derive(Debug, Args)]
struct AddTextArgs {
    /// Text to store (use '-' to read stdin)
    text: String,
    #[arg(long)]
    title: Option<String>,
    #[arg(long = "type", value_name = "TYPE")]
    item_type: Option<String>,
    #[arg(long)]
    security_level: Option<String>,
    /// local_only (default) or cloud_allowed; cloud_allowed lets remote models use it
    #[arg(long)]
    cloud_policy: Option<String>,
    #[arg(long)]
    source_app: Option<String>,
}

#[derive(Debug, Args)]
struct AddUrlArgs {
    url: String,
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    security_level: Option<String>,
    /// local_only (default) or cloud_allowed; cloud_allowed lets remote models use it
    #[arg(long)]
    cloud_policy: Option<String>,
    #[arg(long)]
    source_app: Option<String>,
}

#[derive(Debug, Args)]
struct SearchArgs {
    query: String,
    #[arg(long, allow_negative_numbers = true, default_value_t = 20)]
    limit: i64,
    #[arg(long, value_enum, default_value = "hybrid")]
    mode: SearchModeArg,
    #[arg(long = "type", value_name = "TYPE")]
    item_type: Option<String>,
    #[arg(long)]
    category: Option<String>,
    /// Require this tag (repeatable)
    #[arg(long = "tag")]
    tags: Vec<String>,
    #[arg(long)]
    updated_after: Option<String>,
    #[arg(long)]
    updated_before: Option<String>,
    #[arg(long)]
    security_level: Option<String>,
}

#[derive(Debug, Args)]
struct AskArgs {
    question: String,
    #[arg(long, allow_negative_numbers = true, default_value_t = 8)]
    limit: i64,
    /// auto uses the configured chat model, otherwise extracts quotes
    #[arg(long, value_enum, default_value = "auto")]
    mode: AskModeArg,
    #[arg(long = "type", value_name = "TYPE")]
    item_type: Option<String>,
    #[arg(long)]
    category: Option<String>,
    #[arg(long = "tag")]
    tags: Vec<String>,
    #[arg(long)]
    updated_after: Option<String>,
    #[arg(long)]
    updated_before: Option<String>,
    #[arg(long)]
    security_level: Option<String>,
}

#[derive(Debug, Args)]
struct ShowArgs {
    item_id: String,
    #[arg(long)]
    include_deleted: bool,
}

#[derive(Debug, Args)]
struct ListArgs {
    #[arg(long, allow_negative_numbers = true, default_value_t = 50)]
    limit: i64,
    #[arg(long, allow_negative_numbers = true, default_value_t = 0)]
    offset: i64,
    #[arg(long = "type", value_name = "TYPE")]
    item_type: Option<String>,
    #[arg(long)]
    security_level: Option<String>,
    #[arg(long)]
    include_deleted: bool,
}

#[derive(Debug, Args)]
struct JobsArgs {
    #[arg(long)]
    status: Option<String>,
    #[arg(long)]
    item_id: Option<String>,
    #[arg(long, allow_negative_numbers = true, default_value_t = 100)]
    limit: i64,
    #[arg(long, allow_negative_numbers = true, default_value_t = 0)]
    offset: i64,
}

#[derive(Debug, Args)]
struct JobIdArgs {
    job_id: String,
}

#[derive(Debug, Args)]
struct ProcessArgs {
    #[arg(long, allow_negative_numbers = true)]
    max_jobs: Option<i64>,
}

#[derive(Debug, Subcommand)]
enum IndexCommand {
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
struct IndexPendingArgs {
    #[arg(long, allow_negative_numbers = true, default_value_t = 100)]
    limit: i64,
}

#[derive(Debug, Subcommand)]
enum RagCommand {
    /// Show providers, vector generation and index state
    Status,
    /// Print persisted RAG settings
    Settings,
    /// Update embedding/LLM provider settings
    Configure(RagConfigureArgs),
}

#[derive(Debug, Args)]
struct RagConfigureArgs {
    #[arg(long, value_enum)]
    embedding_provider: Option<EmbeddingProviderArg>,
    #[arg(long)]
    embedding_model: Option<String>,
    #[arg(long, allow_negative_numbers = true)]
    embedding_dimensions: Option<i64>,
    #[arg(long)]
    embedding_base_url: Option<String>,
    /// Name of an environment variable holding the API key
    #[arg(long)]
    embedding_api_key_env: Option<String>,
    #[arg(long, value_enum)]
    llm_provider: Option<LlmProviderArg>,
    #[arg(long)]
    llm_model: Option<String>,
    #[arg(long)]
    llm_base_url: Option<String>,
    #[arg(long)]
    llm_api_key_env: Option<String>,
    #[arg(long, allow_negative_numbers = true)]
    llm_temperature: Option<f64>,
    #[arg(long, allow_negative_numbers = true)]
    llm_max_tokens: Option<i64>,
}

#[derive(Debug, Subcommand)]
enum AgentCommand {
    /// Orchestrate tools to answer a question
    Ask(AgentAskArgs),
    /// Show recent agent tool invocations
    Audit(AgentAuditArgs),
}

#[derive(Debug, Args)]
struct AgentAskArgs {
    question: String,
    #[arg(long, allow_negative_numbers = true, default_value_t = 8)]
    limit: i64,
    /// auto uses the chat model when configured, otherwise a fixed plan
    #[arg(long, value_enum, default_value = "auto")]
    mode: AgentModeArg,
    #[arg(long)]
    session_id: Option<String>,
}

#[derive(Debug, Args)]
struct AgentAuditArgs {
    #[arg(long)]
    session_id: Option<String>,
    #[arg(long, allow_negative_numbers = true, default_value_t = 50)]
    limit: i64,
}

#[derive(Debug, Subcommand)]
enum MemoryCommand {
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
}

#[derive(Debug, Args)]
struct MemoryOverviewArgs {
    /// Compute from authoritative tables instead of a stored snapshot
    #[arg(long)]
    live: bool,
}

#[derive(Debug, Args)]
struct MemoryCompositionArgs {
    #[arg(long, default_value = "primary_type")]
    dimension: String,
}

#[derive(Debug, Args)]
struct MemoryCompletenessArgs {
    #[arg(long, allow_negative_numbers = true, default_value_t = 200)]
    limit: i64,
}

#[derive(Debug, Args)]
struct MemoryDemandsArgs {
    #[arg(long, allow_negative_numbers = true, default_value_t = 50)]
    limit: i64,
}

#[derive(Debug, Args)]
struct MemoryFindArgs {
    query: String,
    #[arg(long)]
    kind: Option<String>,
    #[arg(long)]
    status: Option<String>,
    #[arg(long, allow_negative_numbers = true, default_value_t = 20)]
    limit: i64,
}

#[derive(Debug, Args)]
struct MemoryReadArgs {
    #[arg(value_name = "REF")]
    reference: String,
    #[arg(long, allow_negative_numbers = true, default_value_t = 0)]
    offset: i64,
    #[arg(long, allow_negative_numbers = true, default_value_t = 2000)]
    limit: i64,
}

#[derive(Debug, Args)]
struct MemoryUpdateSettingsArgs {
    /// Start collecting behaviour evidence for demand learning
    #[arg(long, conflicts_with = "disable_collection")]
    enable_collection: bool,
    /// Stop collecting behaviour evidence
    #[arg(long, conflicts_with = "enable_collection")]
    disable_collection: bool,
    /// Also persist raw query text (private, local only)
    #[arg(long, conflicts_with = "no_store_query_text")]
    store_query_text: bool,
    /// Drop raw query text from behaviour evidence
    #[arg(long, conflicts_with = "store_query_text")]
    no_store_query_text: bool,
    /// Decay half life in days for demand scoring
    #[arg(long, allow_negative_numbers = true)]
    half_life_days: Option<i64>,
}

#[derive(Debug, Args)]
struct MemoryAuditArgs {
    #[arg(long, allow_negative_numbers = true, default_value_t = 50)]
    limit: i64,
}

#[derive(Debug, Subcommand)]
enum ModelCommand {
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
struct ModelDownloadArgs {
    /// Catalog profile id: tiny, base, small, medium, large-v3, large-v3-turbo or large-v3-turbo-q5_0
    profile: String,
}

#[derive(Debug, Args)]
struct ModelImportArgs {
    /// Local ggml `.bin` file to copy into the managed model directory
    path: String,
}

#[derive(Debug, Args)]
struct ModelUseArgs {
    /// Existing local ggml model file (not copied)
    path: String,
}

#[derive(Debug, Subcommand)]
enum McpCommand {
    /// Serve info tools over MCP stdio (wired in the M7 T2 batch)
    Serve(McpServeArgs),
}

#[derive(Debug, Args)]
struct McpServeArgs {
    /// Use the stdio transport (required)
    #[arg(long, required = true)]
    stdio: bool,
    /// Allow info_capture and info_update; writes are denied by default
    #[arg(long)]
    allow_write: bool,
    /// Allow info_ask; denied by default
    #[arg(long)]
    allow_ask: bool,
    /// Allow info_ask to use the configured chat model
    #[arg(long)]
    allow_llm: bool,
    /// Disable read tools (read access is allowed by default)
    #[arg(long)]
    no_read: bool,
    /// Grant the memory:read scope
    #[arg(long)]
    allow_memory_read: bool,
    /// Grant the memory:write scope (no write tool in this release)
    #[arg(long)]
    allow_memory_write: bool,
    /// Maximum serialized tool response size in characters
    #[arg(long, allow_negative_numbers = true, default_value_t = 16000)]
    max_output_chars: u32,
}

impl McpServeArgs {
    /// The raw switches before environment-variable grants are merged.
    fn flags(&self) -> McpFlags {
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
    fn policy(&self) -> Result<McpPolicy, IwError> {
        policy_from_flags(&self.flags(), |name| std::env::var(name).ok())
    }
}

// ----------------------------------------------------------------------
// Entry points
// ----------------------------------------------------------------------

/// Run the CLI against the process stdin and the given output writers.
///
/// `main` calls this with the locked std streams; tests call the lower-level
/// [`run_cli_with_io`] with an explicit stdin and buffers.
///
/// `mcp serve` is intercepted before any stdio lock is taken: the MCP protocol
/// owns the process stdio, so the transport must be free to read/write it from
/// its own blocking threads.
pub fn run_cli<I>(argv: I, out: &mut dyn Write, err: &mut dyn Write) -> ExitCode
where
    I: IntoIterator<Item = OsString>,
{
    let raw: Vec<OsString> = argv.into_iter().collect();
    if let Some(code) = run_mcp_stdio_if_requested(&raw) {
        return code;
    }
    let mut stdin = std::io::stdin().lock();
    run_cli_with_io(raw, &mut stdin, out, err)
}

/// Serve `mcp serve --stdio` when the arguments select it, before any caller
/// takes a stdio lock.
///
/// Returned `None` means the arguments are not the MCP serve command (including
/// parse errors and `--help`, which the normal CLI path reports). `Some(code)`
/// means the stdio session ran to completion or failed; the process should exit
/// with that code.
///
/// MCP stdout is the JSON-RPC transport, so diagnostics (including a `--json`
/// failure envelope) go to stderr only.
#[must_use]
pub fn run_mcp_stdio_if_requested(argv: &[OsString]) -> Option<ExitCode> {
    let parse_argv = std::iter::once(OsString::from("infoworld")).chain(argv.iter().cloned());
    let cli = Cli::try_parse_from(parse_argv).ok()?;
    let Command::Mcp(McpCommand::Serve(args)) = &cli.command else {
        return None;
    };
    let operation = cli.command.operation();
    Some(match serve_mcp_command(cli.data_dir.as_deref(), args) {
        Ok(()) => ExitCode::Ok,
        Err(error) => {
            let mut stderr = std::io::stderr().lock();
            if cli.json {
                print_json(&mut stderr, &failure_envelope(&error, Some(operation)));
            } else {
                let _ = writeln!(
                    stderr,
                    "error: {}: {}",
                    error.code().as_str(),
                    error.message()
                );
            }
            exit_code_for(&error)
        }
    })
}

/// Run the CLI with injectable stdin/stdout/stderr (used by the tests).
///
/// For `mcp serve` the transport always owns the process's real stdin/stdout
/// (the MCP stdio contract); the injected writers only receive a startup
/// failure. Tests that exercise the protocol drive the real binary instead.
pub fn run_cli_with_io<I>(
    argv: I,
    stdin: &mut dyn Read,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> ExitCode
where
    I: IntoIterator<Item = OsString>,
{
    let raw: Vec<OsString> = argv.into_iter().collect();
    // Parse errors cannot know whether `--json` won the parse, so detect the
    // request from the raw arguments exactly like the legacy `main`.
    let json_requested = raw.iter().any(|argument| argument == "--json");
    // `Parser::try_parse_from` treats the first item as the program name.
    let parse_argv = std::iter::once(OsString::from("infoworld")).chain(raw);
    let cli = match Cli::try_parse_from(parse_argv) {
        Ok(cli) => cli,
        Err(error) => {
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                let _ = write!(out, "{error}");
                return ExitCode::Ok;
            }
            let message = first_error_line(&error);
            if json_requested {
                print_json(
                    err,
                    &generic_failure_envelope("usage_error", &message, None),
                );
            } else {
                let _ = writeln!(err, "error: usage_error: {message}");
            }
            return ExitCode::Usage;
        }
    };
    let operation = cli.command.operation();
    if let Command::Mcp(McpCommand::Serve(args)) = &cli.command {
        return match serve_mcp_command(cli.data_dir.as_deref(), args) {
            Ok(()) => ExitCode::Ok,
            Err(error) => {
                if cli.json {
                    print_json(err, &failure_envelope(&error, Some(operation)));
                } else {
                    let _ = writeln!(err, "error: {}: {}", error.code().as_str(), error.message());
                }
                exit_code_for(&error)
            }
        };
    }
    let core = match IwCore::open(cli.data_dir.as_deref()) {
        Ok(core) => core,
        Err(error) => return report_error(&error, operation, cli.json, err),
    };
    match dispatch(&cli.command, &core, cli.json, out, stdin) {
        Ok(()) => ExitCode::Ok,
        Err(error) => report_error(&error, operation, cli.json, err),
    }
}

/// Extract the one-line human message from a clap error (`error: ...` line).
fn first_error_line(error: &clap::Error) -> String {
    let rendered = error.to_string();
    let first = rendered.lines().next().unwrap_or_default().trim();
    first.strip_prefix("error: ").unwrap_or(first).to_owned()
}

fn report_error(error: &IwError, operation: &str, json: bool, err: &mut dyn Write) -> ExitCode {
    if json {
        print_json(err, &failure_envelope(error, Some(operation)));
    } else {
        let _ = writeln!(err, "error: {}: {}", error.code().as_str(), error.message());
    }
    exit_code_for(error)
}

fn dispatch(
    command: &Command,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
    stdin: &mut dyn Read,
) -> Result<(), IwError> {
    match command {
        Command::Add(args) => handle_add(args, core, json, out),
        Command::AddText(args) => handle_add_text(args, core, json, out, stdin),
        Command::AddUrl(args) => handle_add_url(args, core, json, out),
        Command::Search(args) => handle_search(args, core, json, out),
        Command::Ask(args) => handle_ask(args, core, json, out),
        Command::Show(args) => handle_show(args, core, json, out),
        Command::List(args) => handle_list(args, core, json, out),
        Command::Jobs(args) => handle_jobs(args, core, json, out),
        Command::Retry(args) => handle_retry(args, core, json, out),
        Command::Cancel(args) => handle_cancel(args, core, json, out),
        Command::Process(args) => handle_process(args, core, json, out),
        Command::Index(IndexCommand::Status) => handle_index_status(core, json, out),
        Command::Index(IndexCommand::Rebuild) => handle_index_rebuild(core, json, out),
        Command::Index(IndexCommand::Vectors) => handle_index_vectors(core, json, out),
        Command::Index(IndexCommand::Pending(args)) => handle_index_pending(args, core, json, out),
        Command::Rag(RagCommand::Status) => handle_rag_status(core, json, out),
        Command::Rag(RagCommand::Settings) => handle_rag_settings(core, json, out),
        Command::Rag(RagCommand::Configure(args)) => handle_rag_configure(args, core, json, out),
        Command::Agent(AgentCommand::Ask(args)) => handle_agent_ask(args, core, json, out),
        Command::Agent(AgentCommand::Audit(args)) => handle_agent_audit(args, core, json, out),
        Command::Memory(MemoryCommand::Status) => handle_memory_status(core, json, out),
        Command::Memory(MemoryCommand::Overview(args)) => {
            handle_memory_overview(args, core, json, out)
        }
        Command::Memory(MemoryCommand::Composition(args)) => {
            handle_memory_composition(args, core, json, out)
        }
        Command::Memory(MemoryCommand::Completeness(args)) => {
            handle_memory_completeness(args, core, json, out)
        }
        Command::Memory(MemoryCommand::Demands(args)) => {
            handle_memory_demands(args, core, json, out)
        }
        Command::Memory(MemoryCommand::Find(args)) => handle_memory_find(args, core, json, out),
        Command::Memory(MemoryCommand::Read(args)) => handle_memory_read(args, core, json, out),
        Command::Memory(MemoryCommand::Settings) => handle_memory_settings(core, json, out),
        Command::Memory(MemoryCommand::UpdateSettings(args)) => {
            handle_memory_update_settings(args, core, json, out)
        }
        Command::Memory(MemoryCommand::Audit(args)) => handle_memory_audit(args, core, json, out),
        Command::Models(ModelCommand::Status) => handle_models_status(core, json, out),
        Command::Models(ModelCommand::List) => handle_models_list(core, json, out),
        Command::Models(ModelCommand::Download(args)) => {
            handle_models_download(args, core, json, out)
        }
        Command::Models(ModelCommand::Import(args)) => handle_models_import(args, core, json, out),
        Command::Models(ModelCommand::Use(args)) => handle_models_use(args, core, json, out),
        // `mcp serve` is intercepted before the core opens: the MCP stdio
        // transport owns the process stdio and opens its own core. Reaching this
        // arm would be an internal wiring bug, never a user-facing path.
        Command::Mcp(McpCommand::Serve(_)) => Err(IwError::internal(
            "MCP stdio must be served before the core opens",
        )),
    }
}

// ----------------------------------------------------------------------
// Capture
// ----------------------------------------------------------------------

fn handle_add(
    args: &AddArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let mut input = CaptureFileInput::new(args.path.clone());
    input.storage_mode = Some(args.mode.storage_mode());
    input.title.clone_from(&args.title);
    input.item_type = parse_item_type(args.item_type.as_deref())?;
    input.security_level = parse_security_level(args.security_level.as_deref())?;
    input.cloud_policy = parse_cloud_policy(args.cloud_policy.as_deref())?;
    input.source_app.clone_from(&args.source_app);
    input.enqueue_parse = true;
    let captured = core.capture_file(input)?;
    let job_id = captured.job_id;
    let item = captured.item;
    emit_capture(out, json, &item, job_id.as_deref());
    Ok(())
}

fn handle_add_text(
    args: &AddTextArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
    stdin: &mut dyn Read,
) -> Result<(), IwError> {
    let item_type = parse_item_type(args.item_type.as_deref())?;
    let text = if args.text == "-" {
        let mut buffer = String::new();
        stdin
            .read_to_string(&mut buffer)
            .map_err(|_| IwError::new(ErrorCode::FilesystemError, "failed to read stdin"))?;
        buffer
    } else {
        args.text.clone()
    };
    let captured = core.capture_text(CaptureTextInput {
        text,
        title: args.title.clone(),
        item_type,
        security_level: parse_security_level(args.security_level.as_deref())?,
        cloud_policy: parse_cloud_policy(args.cloud_policy.as_deref())?,
        source_app: args.source_app.clone(),
        metadata: None,
    })?;
    let job_id = captured.job_id;
    let item = captured.item;
    emit_capture(out, json, &item, job_id.as_deref());
    Ok(())
}

fn handle_add_url(
    args: &AddUrlArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let captured = core.capture_url(CaptureUrlInput {
        url: args.url.clone(),
        title: args.title.clone(),
        security_level: parse_security_level(args.security_level.as_deref())?,
        cloud_policy: parse_cloud_policy(args.cloud_policy.as_deref())?,
        source_app: args.source_app.clone(),
        metadata: None,
    })?;
    emit_capture(out, json, &captured.item, None);
    Ok(())
}

fn emit_capture(out: &mut dyn Write, json: bool, item: &LibraryItem, job_id: Option<&str>) {
    let pending = job_id.is_some();
    let hint = pending_job_hint(pending);
    if json {
        let data = json!({
            "item_id": item.id,
            "item": item,
            "job_id": job_id,
            "pending": pending,
            "hint": hint,
        });
        print_json(out, &success_envelope(data));
        return;
    }
    let _ = writeln!(out, "Captured {}: {}", item.id, item.title);
    let _ = writeln!(out, "  type: {}", item.primary_type.as_str());
    let _ = writeln!(
        out,
        "  created: {}",
        item.created_at.to_rfc3339_opts(SecondsFormat::Secs, true)
    );
    if let Some(job_id) = job_id {
        let _ = writeln!(out, "  job: {job_id}");
    }
    if let Some(hint) = hint {
        let _ = writeln!(out, "{hint}");
    }
}

// ----------------------------------------------------------------------
// Search / ask / show / list
// ----------------------------------------------------------------------

fn handle_search(
    args: &SearchArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let filters = build_filters(
        args.item_type.as_deref(),
        args.category.as_deref(),
        &args.tags,
        args.updated_after.as_deref(),
        args.updated_before.as_deref(),
        args.security_level.as_deref(),
    )?;
    let limit = u32_arg(args.limit, "limit")?;
    let payload = core.search_hybrid(&args.query, limit, args.mode.mode(), &filters)?;
    if json {
        // Keep the historical document-level `results` key for scripts while
        // exposing the fused hits and channel diagnostics.
        let mut data = payload;
        let hits = data.get("hits").cloned().unwrap_or_else(|| json!([]));
        if let Some(map) = data.as_object_mut() {
            map.insert("results".to_owned(), hits);
        }
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    print_search(payload, out);
    Ok(())
}

fn print_search(payload: Value, out: &mut dyn Write) {
    let hits = payload
        .get("hits")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if hits.is_empty() {
        let _ = writeln!(out, "No results.");
        if payload
            .get("degraded")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let _ = writeln!(out, "  note: {}", text_field(&payload, "degraded_reason"));
        }
        return;
    }
    if payload
        .get("degraded")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let _ = writeln!(
            out,
            "note: vector channel degraded ({})",
            text_field(&payload, "degraded_reason")
        );
    }
    for (index, hit) in hits.iter().enumerate() {
        let mut channels: Vec<&str> = Vec::new();
        if !hit.get("fts_rank").is_none_or(Value::is_null) {
            channels.push("fts");
        }
        if !hit.get("vector_rank").is_none_or(Value::is_null) {
            channels.push("vector");
        }
        let channel = if channels.is_empty() {
            "n/a".to_owned()
        } else {
            channels.join("/")
        };
        let score = hit.get("score").and_then(Value::as_f64).unwrap_or(0.0);
        let _ = writeln!(
            out,
            "{}. {score:.6}  {}  [{}]  ({channel})",
            index + 1,
            text_field(hit, "title"),
            text_field(hit, "primary_type")
        );
        let _ = writeln!(out, "   {}", text_field(hit, "item_id"));
        if let Some(locator) = hit.get("source_locator").and_then(Value::as_str) {
            let _ = writeln!(out, "   locator: {locator}");
        }
        let snippet = hit
            .get("snippet")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !snippet.is_empty() {
            let _ = writeln!(out, "   {snippet}");
        }
    }
}

fn handle_ask(
    args: &AskArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let filters = build_filters(
        args.item_type.as_deref(),
        args.category.as_deref(),
        &args.tags,
        args.updated_after.as_deref(),
        args.updated_before.as_deref(),
        args.security_level.as_deref(),
    )?;
    let limit = u32_arg(args.limit, "limit")?;
    let payload = core.ask(&args.question, limit, args.mode.mode(), &filters)?;
    if json {
        print_json(out, &success_envelope(payload));
        return Ok(());
    }
    print_answer(&payload, out);
    Ok(())
}

fn print_answer(payload: &Value, out: &mut dyn Write) {
    if let Some(answer) = payload.get("answer").and_then(Value::as_str) {
        if !answer.is_empty() {
            let _ = writeln!(out, "{answer}");
        }
    }
    for citation in payload
        .get("citations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let locator = citation
            .get("source_locator")
            .and_then(Value::as_str)
            .map(|locator| format!("  locator={locator}"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "[{}] {} ({}){locator}",
            text_field(citation, "index"),
            text_field(citation, "title"),
            text_field(citation, "item_id")
        );
    }
    let _ = writeln!(
        out,
        "\nmode={} status={} grounded={}",
        text_field(payload, "mode"),
        text_field(payload, "status"),
        payload
            .get("grounded")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    );
    if payload
        .get("degraded")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let _ = writeln!(out, "degraded: {}", text_field(payload, "degraded_reason"));
    }
    let excluded = payload
        .get("excluded_cloud_items")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if excluded > 0 {
        let _ = writeln!(
            out,
            "excluded from remote model: {excluded} local-only item(s)"
        );
    }
}

fn handle_show(
    args: &ShowArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let item = core
        .get_item_including_deleted(&args.item_id, args.include_deleted)?
        .ok_or_else(|| IwError::item_not_found(&args.item_id))?;
    if json {
        print_json(out, &success_envelope(json!(item)));
        return Ok(());
    }
    print_item(&item, out);
    Ok(())
}

fn print_item(item: &LibraryItem, out: &mut dyn Write) {
    let _ = writeln!(out, "ID:       {}", item.id);
    let _ = writeln!(out, "Title:    {}", item.title);
    let _ = writeln!(out, "Type:     {}", item.primary_type.as_str());
    let _ = writeln!(out, "Security: {}", item.security_level.as_str());
    let _ = writeln!(
        out,
        "Created:  {}",
        item.created_at.to_rfc3339_opts(SecondsFormat::Micros, true)
    );
    let _ = writeln!(
        out,
        "Updated:  {}",
        item.updated_at.to_rfc3339_opts(SecondsFormat::Micros, true)
    );
    if let Some(deleted_at) = item.deleted_at {
        let _ = writeln!(
            out,
            "Deleted:  {}",
            deleted_at.to_rfc3339_opts(SecondsFormat::Micros, true)
        );
    }
    let _ = writeln!(
        out,
        "Source:   {} ({})",
        item.source.label,
        item.source.kind.as_str()
    );
    if let Some(location) = &item.source.location {
        let _ = writeln!(out, "Locator:  {location}");
    }
    if !item.content.is_empty() {
        let _ = writeln!(out, "Text:");
        let _ = writeln!(out, "{}", item.content);
    }
}

fn handle_list(
    args: &ListArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let offset = u32_arg(args.offset, "offset")?;
    let item_type = parse_item_type(args.item_type.as_deref())?;
    let security_level = parse_security_level(args.security_level.as_deref())?;
    let items = core.list_filtered(
        limit,
        offset,
        item_type,
        security_level,
        args.include_deleted,
    )?;
    let count = items.len();
    if json {
        let data = json!({
            "items": items,
            "count": count,
            "limit": limit,
            "offset": offset,
            "include_deleted": args.include_deleted,
        });
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    if items.is_empty() {
        let _ = writeln!(out, "No items.");
        return Ok(());
    }
    let _ = writeln!(
        out,
        "ID                                    TYPE       UPDATED                   TITLE"
    );
    for item in &items {
        let deleted = if item.deleted_at.is_some() {
            " [deleted]"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "{}  {:<9}  {:<24}  {}{deleted}",
            item.id,
            item.primary_type.as_str(),
            item.updated_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            item.title
        );
    }
    let _ = writeln!(out, "\n{count} item(s); limit={limit} offset={offset}");
    Ok(())
}

// ----------------------------------------------------------------------
// Jobs
// ----------------------------------------------------------------------

fn handle_jobs(
    args: &JobsArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let offset = u32_arg(args.offset, "offset")?;
    let data = core.list_jobs(
        args.status.as_deref(),
        args.item_id.as_deref(),
        limit,
        offset,
    )?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    print_jobs(&data, out);
    Ok(())
}

fn print_jobs(data: &Value, out: &mut dyn Write) {
    let jobs = data
        .get("jobs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if jobs.is_empty() {
        let _ = writeln!(out, "No jobs.");
        return;
    }
    for job in &jobs {
        let item = job
            .get("item_title")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                job.get("item_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "-".to_owned());
        let _ = writeln!(
            out,
            "{}  {:<10}  {:<16}  progress={:>3}%  attempts={}/{}  item={item}",
            text_field(job, "id"),
            text_field(job, "status"),
            text_field(job, "type"),
            text_field(job, "progress"),
            text_field(job, "attempts"),
            text_field(job, "max_attempts")
        );
        if let Some(error_code) = job.get("error_code").and_then(Value::as_str) {
            let _ = writeln!(
                out,
                "  error: {error_code}: {}",
                job.get("error_message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            );
        }
    }
}

fn handle_retry(
    args: &JobIdArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let job = core.retry_job(&args.job_id)?;
    if json {
        print_json(out, &success_envelope(job));
    } else {
        let _ = writeln!(
            out,
            "Queued {} (status={})",
            text_field(&job, "id"),
            text_field(&job, "status")
        );
    }
    Ok(())
}

fn handle_cancel(
    args: &JobIdArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let job = core.cancel_job(&args.job_id)?;
    if json {
        print_json(out, &success_envelope(job));
    } else {
        let _ = writeln!(
            out,
            "Cancelled {} (status={})",
            text_field(&job, "id"),
            text_field(&job, "status")
        );
    }
    Ok(())
}

fn handle_process(
    args: &ProcessArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    // Python's `process_jobs(max_jobs=None)` runs until idle; the embedded
    // worker takes a hard cap, so an omitted flag means "no practical cap".
    let max_jobs = match args.max_jobs {
        None => usize::MAX,
        Some(value) if value < 0 => {
            return Err(IwError::validation(
                "max_jobs",
                "max_jobs must be a non-negative integer",
            ))
        }
        Some(value) => usize::try_from(value).unwrap_or(usize::MAX),
    };
    let jobs = core.process_jobs(max_jobs)?;
    let payloads: Vec<Value> = jobs.iter().map(job_payload).collect();
    let data = json!({"jobs": payloads, "count": payloads.len()});
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    if payloads.is_empty() {
        let _ = writeln!(out, "No ready jobs.");
        return Ok(());
    }
    for job in &payloads {
        let _ = writeln!(
            out,
            "{}  {}  item={}  progress={}",
            text_field(job, "id"),
            text_field(job, "status"),
            text_field(job, "item_id"),
            text_field(job, "progress")
        );
        if let Some(error_code) = job.get("error_code").and_then(Value::as_str) {
            let _ = writeln!(
                out,
                "  error: {error_code}: {}",
                job.get("error_message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            );
        }
    }
    Ok(())
}

/// The Python `Job.to_dict()` shape for jobs returned by `process_jobs`.
fn job_payload(job: &Job) -> Value {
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

fn timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Micros, false)
}

// ----------------------------------------------------------------------
// Index / RAG
// ----------------------------------------------------------------------

fn handle_index_status(core: &IwCore, json: bool, out: &mut dyn Write) -> Result<(), IwError> {
    let data = core.index_status()?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let _ = writeln!(
        out,
        "Generation: {}",
        text_field(&data, "active_generation")
    );
    let _ = writeln!(out, "Chunker:    {}", text_field(&data, "chunker_version"));
    let _ = writeln!(out, "Status:     {}", text_field(&data, "status"));
    let _ = writeln!(out, "Documents:  {}", text_field(&data, "document_count"));
    let _ = writeln!(out, "Chunks:     {}", text_field(&data, "chunk_count"));
    Ok(())
}

fn handle_index_rebuild(core: &IwCore, json: bool, out: &mut dyn Write) -> Result<(), IwError> {
    let data = core.rebuild_index()?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let _ = writeln!(
        out,
        "Built generation {} ({} documents, {} chunks)",
        text_field(&data, "active_generation"),
        text_field(&data, "document_count"),
        text_field(&data, "chunk_count")
    );
    Ok(())
}

fn handle_index_vectors(core: &IwCore, json: bool, out: &mut dyn Write) -> Result<(), IwError> {
    let data = core.rebuild_vector_index()?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let _ = writeln!(
        out,
        "Built embedding generation {} ({} chunks, {}/{}, dims={})",
        text_field(&data, "generation"),
        text_field(&data, "chunk_count"),
        text_field(&data, "provider_id"),
        text_field(&data, "model"),
        text_field(&data, "dimensions")
    );
    Ok(())
}

fn handle_index_pending(
    args: &IndexPendingArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let data = core.index_pending_vectors(limit)?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let _ = writeln!(
        out,
        "Embedded {} chunk(s).",
        text_field(&data, "embedded_chunks")
    );
    let pending = data
        .get("pending_items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !pending.is_empty() {
        let joined = pending
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "Still pending: {joined}");
    }
    Ok(())
}

fn handle_rag_status(core: &IwCore, json: bool, out: &mut dyn Write) -> Result<(), IwError> {
    let data = core.rag_status()?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    print_rag_status(&data, out);
    Ok(())
}

fn print_rag_status(data: &Value, out: &mut dyn Write) {
    let embedding = data.get("embedding").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Embedding: {} / {} (dims={}, {})",
        text_field(&embedding, "provider"),
        text_field(&embedding, "model"),
        text_field(&embedding, "dimensions"),
        if embedding
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "available"
        } else {
            "unavailable"
        }
    );
    let vector = data.get("vector_index").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Vector index: generation={} status={} chunks={}/{} pending={} usable={}",
        text_field(&vector, "generation"),
        text_field(&vector, "status"),
        text_field(&vector, "chunk_count"),
        text_field(&vector, "expected_chunk_count"),
        text_field(&vector, "pending_chunks"),
        vector
            .get("usable")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    );
    if let Some(last_error) = vector.get("last_error").and_then(Value::as_str) {
        let _ = writeln!(out, "  last error: {last_error}");
    }
    let chat = data.get("chat").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Chat: {} / {} ({})",
        text_field(&chat, "provider"),
        text_field(&chat, "model"),
        if chat
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "available"
        } else {
            "unavailable"
        }
    );
    let index = data.get("index").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Chunk index: generation={} chunks={}",
        text_field(&index, "active_generation"),
        text_field(&index, "chunk_count")
    );
}

fn handle_rag_settings(core: &IwCore, json: bool, out: &mut dyn Write) -> Result<(), IwError> {
    let data = core.rag_settings()?;
    if json {
        print_json(out, &success_envelope(data));
    } else {
        print_pretty_json(out, &data);
    }
    Ok(())
}

fn handle_rag_configure(
    args: &RagConfigureArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let mut embedding = Map::new();
    if let Some(provider) = args.embedding_provider {
        embedding.insert("provider".to_owned(), json!(provider.wire()));
    }
    insert_optional(&mut embedding, "model", args.embedding_model.as_deref());
    if let Some(dimensions) = args.embedding_dimensions {
        embedding.insert("dimensions".to_owned(), json!(dimensions));
    }
    insert_optional(
        &mut embedding,
        "base_url",
        args.embedding_base_url.as_deref(),
    );
    insert_optional(
        &mut embedding,
        "api_key_env",
        args.embedding_api_key_env.as_deref(),
    );

    let mut llm = Map::new();
    if let Some(provider) = args.llm_provider {
        llm.insert("provider".to_owned(), json!(provider.wire()));
    }
    insert_optional(&mut llm, "model", args.llm_model.as_deref());
    insert_optional(&mut llm, "base_url", args.llm_base_url.as_deref());
    insert_optional(&mut llm, "api_key_env", args.llm_api_key_env.as_deref());
    if let Some(temperature) = args.llm_temperature {
        llm.insert("temperature".to_owned(), json!(temperature));
    }
    if let Some(max_tokens) = args.llm_max_tokens {
        llm.insert("max_tokens".to_owned(), json!(max_tokens));
    }

    if embedding.is_empty() && llm.is_empty() {
        return Err(IwError::validation(
            "settings",
            "provide at least one RAG setting to update",
        ));
    }
    let mut patch = Map::new();
    if !embedding.is_empty() {
        patch.insert("embedding".to_owned(), Value::Object(embedding));
    }
    if !llm.is_empty() {
        patch.insert("llm".to_owned(), Value::Object(llm));
    }
    let data = core.update_rag_settings(&Value::Object(patch))?;
    if json {
        print_json(out, &success_envelope(data));
    } else {
        print_rag_status(&data, out);
    }
    Ok(())
}

fn insert_optional(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        map.insert(key.to_owned(), json!(value));
    }
}

// ----------------------------------------------------------------------
// Agent
// ----------------------------------------------------------------------

fn handle_agent_ask(
    args: &AgentAskArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let confirmed: BTreeSet<String> = BTreeSet::new();
    let limit = u32_arg(args.limit, "limit")?;
    let payload = core.agent_ask(
        &args.question,
        args.session_id.as_deref(),
        args.mode.mode(),
        limit,
        &confirmed,
    )?;
    if json {
        print_json(out, &success_envelope(payload));
        return Ok(());
    }
    if let Some(answer) = payload.get("answer").and_then(Value::as_str) {
        if answer.is_empty() {
            let _ = writeln!(out, "(no answer)");
        } else {
            let _ = writeln!(out, "{answer}");
        }
    } else {
        let _ = writeln!(out, "(no answer)");
    }
    for citation in payload
        .get("citations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let _ = writeln!(
            out,
            "[{}] {} ({})",
            text_field(citation, "index"),
            text_field(citation, "title"),
            text_field(citation, "item_id")
        );
    }
    let _ = writeln!(
        out,
        "\nmode={} status={} steps={}",
        text_field(&payload, "mode"),
        text_field(&payload, "status"),
        text_field(&payload, "steps")
    );
    for record in payload
        .get("tool_trace")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let mut line = format!(
            "- {} ok={}",
            text_field(record, "name"),
            record.get("ok").and_then(Value::as_bool).unwrap_or(false)
        );
        if let Some(error_code) = record.get("error_code").and_then(Value::as_str) {
            line.push_str(&format!(" error={error_code}"));
        }
        let _ = writeln!(out, "{line}");
    }
    Ok(())
}

fn handle_agent_audit(
    args: &AgentAuditArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let audit = core.agent_audit(args.session_id.as_deref(), limit)?;
    let entries = match audit {
        Value::Array(entries) => entries,
        other => vec![other],
    };
    let count = entries.len();
    let data = json!({"entries": entries, "count": count});
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    if count == 0 {
        let _ = writeln!(out, "No agent audit entries.");
        return Ok(());
    }
    for entry in data
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let _ = writeln!(
            out,
            "{}  {:<16} {:<18} risk={} session={}",
            text_field(entry, "created_at"),
            text_field(entry, "tool"),
            text_field(entry, "outcome"),
            text_field(entry, "risk"),
            text_field(entry, "session_id")
        );
        if let Some(error_code) = entry.get("error_code").and_then(Value::as_str) {
            let _ = writeln!(out, "  error: {error_code}");
        }
    }
    Ok(())
}

// ----------------------------------------------------------------------
// Persistent memory
// ----------------------------------------------------------------------

fn handle_memory_status(core: &IwCore, json: bool, out: &mut dyn Write) -> Result<(), IwError> {
    let data = core.memory_status()?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    print_memory_status(&data, out);
    Ok(())
}

fn print_memory_status(data: &Value, out: &mut dyn Write) {
    let collection = data.get("collection").cloned().unwrap_or(Value::Null);
    let outbox = data.get("outbox").cloned().unwrap_or(Value::Null);
    let counts = outbox.get("counts").cloned().unwrap_or(Value::Null);
    let snapshots = data.get("snapshots").cloned().unwrap_or(Value::Null);
    let totals = data.get("counts").cloned().unwrap_or(Value::Null);
    let coverage = data.get("coverage").cloned().unwrap_or(Value::Null);
    let _ = writeln!(out, "Schema:      {}", text_field(data, "schema_version"));
    let _ = writeln!(
        out,
        "Collection:  {} store_query_text={} backfill={}",
        if collection
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "enabled"
        } else {
            "disabled"
        },
        if collection
            .get("store_query_text")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "on"
        } else {
            "off"
        },
        text_field(&collection, "backfill_status")
    );
    let _ = writeln!(
        out,
        "Observing:   {}",
        text_field(&collection, "observation_started_at")
    );
    let _ = writeln!(
        out,
        "Outbox:      head={} pending={} processing={} done={} failed={}",
        text_field(&outbox, "head_sequence"),
        count_field(&counts, "pending"),
        count_field(&counts, "processing"),
        count_field(&counts, "done"),
        count_field(&counts, "failed")
    );
    let _ = writeln!(
        out,
        "Snapshots:   ready={} stale={} failed={} building={}",
        count_field(&snapshots, "ready_count"),
        count_field(&snapshots, "stale_count"),
        count_field(&snapshots, "failed_count"),
        count_field(&snapshots, "building_count")
    );
    let _ = writeln!(
        out,
        "Counts:      entries={} events={} demands={} suppressions={}",
        count_field(&totals, "entries"),
        count_field(&totals, "events"),
        count_field(&totals, "demands"),
        count_field(&totals, "suppressions")
    );
    let _ = writeln!(out, "Coverage:    {}", text_field(&coverage, "state"));
}

fn handle_memory_overview(
    args: &MemoryOverviewArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let read_mode = if args.live { "live" } else { "snapshot" };
    let data = core.memory_overview(read_mode, "local", None)?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let composition = data.get("composition").cloned().unwrap_or(Value::Null);
    let completeness = data.get("completeness").cloned().unwrap_or(Value::Null);
    let demands = data.get("demands").cloned().unwrap_or(Value::Null);
    let _ = writeln!(out, "Mode:        {}", text_field(&data, "read_mode"));
    let _ = writeln!(out, "State:       {}", text_field(&data, "state"));
    let _ = writeln!(out, "As of:       {}", text_field(&data, "as_of"));
    let _ = writeln!(out, "Snapshot:    {}", text_field(&data, "snapshot_id"));
    if composition.is_object() {
        let totals = composition.get("totals").cloned().unwrap_or(Value::Null);
        let _ = writeln!(
            out,
            "Totals:      items={} assets={}",
            text_field(&totals, "item_count"),
            text_field(&totals, "asset_count")
        );
    } else {
        let _ = writeln!(out, "Totals:      - (no ready snapshot; use --live)");
    }
    if completeness.is_object() {
        let units = completeness.get("units").cloned().unwrap_or(Value::Null);
        let _ = writeln!(
            out,
            "Complete:    succeeded={} pending={} failed={} unknown={} complete={} state={}",
            text_field(&units, "succeeded"),
            text_field(&units, "pending"),
            text_field(&units, "failed"),
            text_field(&units, "unknown"),
            completeness
                .get("complete")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            text_field(&completeness, "completion_state")
        );
    } else {
        let _ = writeln!(out, "Complete:    - (no ready snapshot; use --live)");
    }
    if demands.is_object() {
        let _ = writeln!(out, "Demands:     count={}", text_field(&demands, "count"));
    } else {
        let _ = writeln!(out, "Demands:     - (no ready snapshot; use --live)");
    }
    let counts = data.get("counts").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Counts:      entries={} events={}",
        text_field(&counts, "entries"),
        text_field(&counts, "events")
    );
    let coverage = data.get("coverage").cloned().unwrap_or(Value::Null);
    let _ = writeln!(out, "Coverage:    {}", text_field(&coverage, "state"));
    Ok(())
}

fn handle_memory_composition(
    args: &MemoryCompositionArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let data = core.memory_composition(&args.dimension, None, None, false, "local")?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let _ = writeln!(out, "Dimension:   {}", text_field(&data, "dimension"));
    let buckets = data
        .get("buckets")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if buckets.is_empty() {
        let _ = writeln!(out, "No buckets.");
    }
    for bucket in &buckets {
        let _ = writeln!(
            out,
            "  {}: items={} assets={}",
            text_field(bucket, "key"),
            text_field(bucket, "item_count"),
            text_field(bucket, "asset_count")
        );
    }
    let totals = data.get("totals").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Totals:      items={} assets={}",
        text_field(&totals, "item_count"),
        text_field(&totals, "asset_count")
    );
    let coverage = data.get("coverage").cloned().unwrap_or(Value::Null);
    let _ = writeln!(out, "Coverage:    {}", text_field(&coverage, "state"));
    Ok(())
}

fn handle_memory_completeness(
    args: &MemoryCompletenessArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let data = core.memory_completeness(None, false, limit, "local")?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let units = data.get("units").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Units:       succeeded={} pending={} failed={} unsupported={} unknown={} not_applicable={}",
        text_field(&units, "succeeded"),
        text_field(&units, "pending"),
        text_field(&units, "failed"),
        text_field(&units, "unsupported"),
        text_field(&units, "unknown"),
        text_field(&units, "not_applicable")
    );
    let _ = writeln!(
        out,
        "Complete:    {} state={} known_success_rate={}",
        data.get("complete")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        text_field(&data, "completion_state"),
        text_field(&data, "known_success_rate")
    );
    let _ = writeln!(
        out,
        "Items:       complete={} eligible={} applicable={}",
        text_field(&data, "complete_item_count"),
        text_field(&data, "eligible_item_count"),
        text_field(&data, "applicable_count")
    );
    let coverage = data.get("coverage").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Coverage:    {} unknown={}",
        text_field(&coverage, "state"),
        text_field(&coverage, "unknown_count")
    );
    Ok(())
}

fn handle_memory_demands(
    args: &MemoryDemandsArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let data = core.memory_demands(&[7, 30, 90], limit, "local")?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let windows = data
        .get("windows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let joined = windows
        .iter()
        .map(|window| match window {
            Value::Number(number) => number.to_string(),
            Value::String(text) => text.clone(),
            _ => "-".to_owned(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(
        out,
        "Windows:     {}",
        if joined.is_empty() {
            "-".to_owned()
        } else {
            joined
        }
    );
    let demands = data
        .get("demands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if demands.is_empty() {
        let _ = writeln!(out, "No demands.");
        return Ok(());
    }
    for demand in &demands {
        let item_windows = demand
            .get("windows")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let summary = item_windows
            .iter()
            .map(|window| {
                format!(
                    "{}d={}",
                    text_field(window, "window_days"),
                    text_field(window, "qualified_count")
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let _ = writeln!(
            out,
            "{}  {}  pinned={}  emerging={}  {summary}  {}",
            text_field(demand, "entry_id"),
            text_field(demand, "status"),
            demand
                .get("pinned")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            demand
                .get("emerging")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            text_field(demand, "title")
        );
    }
    let _ = writeln!(out, "\n{} demand(s)", text_field(&data, "count"));
    Ok(())
}

fn handle_memory_find(
    args: &MemoryFindArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let mut params = Map::new();
    params.insert("query".to_owned(), json!(args.query));
    if let Some(kind) = &args.kind {
        params.insert("kind".to_owned(), json!(kind));
    }
    if let Some(status) = &args.status {
        params.insert("status".to_owned(), json!(status));
    }
    let limit = u32_arg(args.limit, "limit")?;
    params.insert("limit".to_owned(), json!(limit));
    params.insert("audience".to_owned(), json!("local"));
    let data = core.memory_find(&Value::Object(params))?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let entries = data
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if entries.is_empty() {
        let _ = writeln!(out, "No memory entries.");
        return Ok(());
    }
    for entry in &entries {
        let _ = writeln!(
            out,
            "{}  {}  {}  {}  {}",
            text_field(entry, "entry_id"),
            text_field(entry, "ref"),
            text_field(entry, "status"),
            text_field(entry, "kind"),
            text_field(entry, "title")
        );
    }
    let _ = writeln!(
        out,
        "\n{} memory entry(ies); limit={} cursor={}",
        text_field(&data, "count"),
        text_field(&data, "limit"),
        text_field(&data, "cursor")
    );
    Ok(())
}

fn handle_memory_read(
    args: &MemoryReadArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let offset = u32_arg(args.offset, "offset")?;
    let limit = u32_arg(args.limit, "limit")?;
    let data = core.memory_read(&args.reference, offset, limit, "local")?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let entry = data.get("entry").cloned().unwrap_or(Value::Null);
    let content = data
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let _ = writeln!(out, "Entry:       {}", text_field(&entry, "entry_id"));
    let _ = writeln!(out, "Ref:         {}", text_field(&data, "ref"));
    let _ = writeln!(
        out,
        "Revision:    {} ({})  status={}  kind={}",
        text_field(&data, "revision"),
        if data
            .get("current")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "current"
        } else {
            "old revision"
        },
        text_field(&entry, "status"),
        text_field(&entry, "kind")
    );
    let _ = writeln!(out, "Title:       {}", text_field(&entry, "title"));
    let _ = writeln!(
        out,
        "Content:     length={} offset={} shown={} next_offset={}",
        text_field(&entry, "content_length"),
        text_field(&data, "offset"),
        content.chars().count(),
        text_field(&data, "next_offset")
    );
    let _ = writeln!(out, "Audience:    {}", text_field(&data, "audience"));
    let coverage = data.get("coverage").cloned().unwrap_or(Value::Null);
    let _ = writeln!(out, "Coverage:    {}", text_field(&coverage, "state"));
    let _ = writeln!(out);
    let _ = writeln!(out, "{content}");
    Ok(())
}

fn handle_memory_settings(core: &IwCore, json: bool, out: &mut dyn Write) -> Result<(), IwError> {
    let data = core.memory_settings()?;
    if json {
        print_json(out, &success_envelope(data));
    } else {
        print_pretty_json(out, &data);
    }
    Ok(())
}

fn handle_memory_update_settings(
    args: &MemoryUpdateSettingsArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let mut patch = Map::new();
    if args.enable_collection {
        patch.insert("demand_collection_enabled".to_owned(), json!(true));
    } else if args.disable_collection {
        patch.insert("demand_collection_enabled".to_owned(), json!(false));
    }
    if args.store_query_text {
        patch.insert("store_query_text".to_owned(), json!(true));
    } else if args.no_store_query_text {
        patch.insert("store_query_text".to_owned(), json!(false));
    }
    if let Some(half_life_days) = args.half_life_days {
        if half_life_days < 0 {
            return Err(IwError::validation(
                "half_life_days",
                "half_life_days must be a non-negative integer",
            ));
        }
        let half_life_days = u32::try_from(half_life_days).unwrap_or(u32::MAX);
        patch.insert("half_life_days".to_owned(), json!(half_life_days));
    }
    if patch.is_empty() {
        return Err(IwError::validation(
            "settings",
            "provide at least one memory setting to update",
        ));
    }
    let data = core.update_memory_settings(&Value::Object(patch))?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let _ = writeln!(
        out,
        "Memory settings updated (revision={}): collection={} store_query_text={} half_life_days={}",
        text_field(&data, "settings_revision"),
        if data
            .get("demand_collection_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "on"
        } else {
            "off"
        },
        if data
            .get("store_query_text")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "on"
        } else {
            "off"
        },
        text_field(&data, "half_life_days")
    );
    Ok(())
}

fn handle_memory_audit(
    args: &MemoryAuditArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let data = core.memory_audit(limit, None)?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let entries = data
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if entries.is_empty() {
        let _ = writeln!(out, "No memory audit entries.");
        return Ok(());
    }
    for entry in &entries {
        let mut target = text_field(entry, "target_kind");
        if let Some(target_id) = entry.get("target_id").and_then(Value::as_str) {
            target = format!("{target}:{target_id}");
        }
        let _ = writeln!(
            out,
            "{}  {}  actor={}  outcome={}  target={target}",
            text_field(entry, "created_at"),
            text_field(entry, "operation"),
            text_field(entry, "actor"),
            text_field(entry, "outcome")
        );
    }
    Ok(())
}

// ----------------------------------------------------------------------
// whisper.cpp model acquisition
// ----------------------------------------------------------------------

fn handle_models_status(core: &IwCore, json: bool, out: &mut dyn Write) -> Result<(), IwError> {
    let status = core.whisper_model_status()?;
    if json {
        print_json(out, &success_envelope(model_status_value(&status)?));
        return Ok(());
    }
    let _ = writeln!(out, "ASR engine: {} ({})", status.engine, status.mode);
    let _ = writeln!(out, "available: {}", yes_no(status.available));
    let _ = writeln!(out, "detail: {}", status.detail);
    match &status.model {
        Some(model) => {
            let _ = writeln!(
                out,
                "model: {} ({} bytes, {})",
                model.name,
                model.size_bytes,
                origin_label(model.origin)
            );
        }
        None => {
            let _ = writeln!(out, "model: not configured");
        }
    }
    let _ = writeln!(out, "catalog: {} fixed profile(s)", status.profiles.len());
    Ok(())
}

fn handle_models_list(core: &IwCore, json: bool, out: &mut dyn Write) -> Result<(), IwError> {
    let profiles = core.whisper_model_profiles();
    if json {
        let data = serde_json::to_value(&profiles)
            .map_err(|_| IwError::internal("failed to serialize the whisper model catalog"))?;
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    if profiles.is_empty() {
        let _ = writeln!(out, "No whisper model profiles are compiled in.");
        return Ok(());
    }
    for profile in &profiles {
        let _ = writeln!(out, "{}", profile_line(profile));
    }
    Ok(())
}

fn handle_models_download(
    args: &ModelDownloadArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    if !json {
        let _ = writeln!(
            out,
            "Downloading whisper model '{}' (SHA1 verified, resumable)…",
            args.profile
        );
    }
    let status = core.download_whisper_model(&args.profile)?;
    emit_model_status(out, json, &status)
}

fn handle_models_import(
    args: &ModelImportArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let status = core.import_whisper_model(&args.path)?;
    emit_model_status(out, json, &status)
}

fn handle_models_use(
    args: &ModelUseArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let status = core.set_whisper_model_path(&args.path)?;
    emit_model_status(out, json, &status)
}

fn emit_model_status(
    out: &mut dyn Write,
    json: bool,
    status: &WhisperModelStatus,
) -> Result<(), IwError> {
    if json {
        print_json(out, &success_envelope(model_status_value(status)?));
        return Ok(());
    }
    match &status.model {
        Some(model) => {
            let _ = writeln!(
                out,
                "Selected whisper model: {} ({} bytes, {})",
                model.name,
                model.size_bytes,
                origin_label(model.origin)
            );
        }
        None => {
            let _ = writeln!(out, "Selected whisper model: not configured");
        }
    }
    let _ = writeln!(
        out,
        "ASR available: {} ({})",
        yes_no(status.available),
        status.detail
    );
    Ok(())
}

fn model_status_value(status: &WhisperModelStatus) -> Result<Value, IwError> {
    serde_json::to_value(status)
        .map_err(|_| IwError::internal("failed to serialize the whisper model status"))
}

fn profile_line(profile: &WhisperModelProfileInfo) -> String {
    format!(
        "{:<24} {:<20} {:>8}  {}",
        profile.id,
        profile.file_name,
        size_mib(profile.size_bytes),
        profile.label
    )
}

fn size_mib(bytes: u64) -> String {
    format!("{:.0} MiB", bytes as f64 / (1024.0 * 1024.0))
}

fn origin_label(origin: WhisperModelOrigin) -> &'static str {
    match origin {
        WhisperModelOrigin::Managed => "managed",
        WhisperModelOrigin::Custom => "custom",
    }
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

// ----------------------------------------------------------------------
// MCP stdio server (transport and lifecycle live in `mcp_server`)
// ----------------------------------------------------------------------

/// Build the session policy and serve the MCP stdio transport.
///
/// The MCP protocol owns the process's real stdin/stdout; the CLI's injectable
/// writers cannot carry the JSON-RPC frames, so tests drive the real
/// `infoworld` binary (see `tests/mcp_stdio.rs`).
fn serve_mcp_command(
    data_dir: Option<&std::path::Path>,
    args: &McpServeArgs,
) -> Result<(), IwError> {
    let policy = args.policy()?;
    crate::mcp_server::serve_stdio(data_dir, policy)
}

// ----------------------------------------------------------------------
// Shared helpers
// ----------------------------------------------------------------------

fn build_filters(
    item_type: Option<&str>,
    category: Option<&str>,
    tags: &[String],
    updated_after: Option<&str>,
    updated_before: Option<&str>,
    security_level: Option<&str>,
) -> Result<SearchFilters, IwError> {
    let mut builder = SearchFilters::builder();
    if let Some(raw) = item_type {
        builder = builder.item_type(ItemType::parse(raw, "item_type")?);
    }
    builder = builder.category(category)?;
    builder = builder.tags(tags)?;
    if let Some(raw) = updated_after {
        builder = builder.updated_after(parse_timestamp(raw, "updated_after")?);
    }
    if let Some(raw) = updated_before {
        builder = builder.updated_before(parse_timestamp(raw, "updated_before")?);
    }
    if let Some(raw) = security_level {
        builder = builder.security_level(SecurityLevel::parse(raw, "security_level")?)?;
    }
    builder.build()
}

fn parse_timestamp(raw: &str, field: &str) -> Result<DateTime<Utc>, IwError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|_| IwError::validation(field, format!("{field} must be an RFC3339 timestamp")))
}

fn parse_item_type(raw: Option<&str>) -> Result<Option<ItemType>, IwError> {
    raw.map(|value| ItemType::parse(value, "item_type"))
        .transpose()
}

fn parse_security_level(raw: Option<&str>) -> Result<Option<SecurityLevel>, IwError> {
    raw.map(|value| SecurityLevel::parse(value, "security_level"))
        .transpose()
}

fn parse_cloud_policy(raw: Option<&str>) -> Result<Option<CloudPolicy>, IwError> {
    raw.map(|value| CloudPolicy::parse(value, "cloud_policy"))
        .transpose()
}

/// Convert a numeric CLI argument to the `u32` range the core facades use.
///
/// Negative values are input errors (exit code 4), not usage errors, matching
/// the legacy service-level validation.
fn u32_arg(value: i64, field: &str) -> Result<u32, IwError> {
    u32::try_from(value)
        .map_err(|_| IwError::validation(field, format!("{field} must be a non-negative integer")))
}

/// Read one field as human display text; absent/null becomes `-`.
fn text_field(value: &Value, key: &str) -> String {
    match value.get(key) {
        None | Some(Value::Null) => "-".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// Read one field as a human count, defaulting to `0` when absent.
fn count_field(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::String(text)) => text.clone(),
        _ => "0".to_owned(),
    }
}

fn print_json(out: &mut dyn Write, value: &Value) {
    let _ = serde_json::to_writer_pretty(&mut *out, value);
    let _ = writeln!(out);
}

fn print_pretty_json(out: &mut dyn Write, value: &Value) {
    let _ = serde_json::to_writer_pretty(&mut *out, value);
    let _ = writeln!(out);
}
