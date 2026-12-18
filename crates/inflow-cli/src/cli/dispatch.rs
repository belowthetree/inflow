use super::agent::{handle_agent_ask, handle_agent_audit};
use super::args::{
    AgentCommand, Cli, Command, EntitiesCommand, IndexCommand, McpCommand, McpServeArgs,
    MemoryCommand, ModelCommand, RagCommand, SubscriptionCommand,
};
use super::capture::{handle_add, handle_add_text, handle_add_url, handle_list, handle_show};
use super::entities::handle_entities_search;
use super::index_rag::{
    handle_index_pending, handle_index_rebuild, handle_index_status, handle_index_vectors,
    handle_rag_configure, handle_rag_settings, handle_rag_status,
};
use super::jobs::{handle_cancel, handle_jobs, handle_process, handle_retry};
use super::memory::{
    handle_memory_audit, handle_memory_clear_behavior, handle_memory_completeness,
    handle_memory_composition, handle_memory_demands, handle_memory_find, handle_memory_overview,
    handle_memory_read, handle_memory_settings, handle_memory_status,
    handle_memory_update_settings,
};
use super::messages::{localize_command, pick, resolve_cli_locale, scan_lang_flag};
use super::models::{
    handle_models_download, handle_models_import, handle_models_list, handle_models_status,
    handle_models_use,
};
use super::present::print_json;
use super::retrieval::{handle_ask, handle_search};
use super::subscriptions::{
    handle_subscription_add, handle_subscription_add_email, handle_subscription_add_maildir,
    handle_subscription_add_webpage, handle_subscription_digest, handle_subscription_discover,
    handle_subscription_export_opml, handle_subscription_import_opml, handle_subscription_list,
    handle_subscription_remove, handle_subscription_runs, handle_subscription_set_enabled,
    handle_subscription_sync, handle_subscription_test,
};

use crate::contracts::{exit_code_for, failure_envelope, generic_failure_envelope, ExitCode};
use clap::error::ErrorKind;
use clap::{CommandFactory, FromArgMatches, Parser};
use inflow_core::{IwCore, IwError, Locale};
use std::ffi::OsString;
use std::io::{Read, Write};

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
    let parse_argv = std::iter::once(OsString::from("inflow")).chain(argv.iter().cloned());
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
    let lang_flag = match scan_lang_flag(&raw) {
        Ok(value) => value,
        Err(message) => {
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
    let locale = match resolve_cli_locale(lang_flag.as_deref()) {
        Ok(locale) => locale,
        Err(message) => {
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
    // `Command::try_get_matches_from` treats the first item as the program name.
    let parse_argv = std::iter::once(OsString::from("inflow")).chain(raw);
    let command = localize_command(Cli::command(), locale);
    let cli = match command
        .try_get_matches_from(parse_argv)
        .and_then(|matches| Cli::from_arg_matches(&matches))
    {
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
                let prefix = pick(locale, "错误", "error");
                let _ = writeln!(err, "{prefix}: usage_error: {message}");
            }
            return ExitCode::Usage;
        }
    };
    let _ = &cli.lang;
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
    if let Command::NativeHost(_) = &cli.command {
        return crate::cli::native_host::run_session(
            stdin,
            out,
            cli.data_dir.as_deref(),
            crate::cli::native_host::DEFAULT_IDLE_TIMEOUT,
        );
    }
    let core = match IwCore::open(cli.data_dir.as_deref()) {
        Ok(core) => core,
        Err(error) => return report_error(&error, operation, cli.json, locale, err),
    };
    core.set_runtime_locale(locale);
    match dispatch(&cli.command, &core, cli.json, out, stdin) {
        Ok(()) => ExitCode::Ok,
        Err(error) => report_error(&error, operation, cli.json, locale, err),
    }
}

/// Extract the one-line human message from a clap error (`error: ...` line).
pub(super) fn first_error_line(error: &clap::Error) -> String {
    let rendered = error.to_string();
    let first = rendered.lines().next().unwrap_or_default().trim();
    first.strip_prefix("error: ").unwrap_or(first).to_owned()
}

pub(super) fn report_error(
    error: &IwError,
    operation: &str,
    json: bool,
    locale: Locale,
    err: &mut dyn Write,
) -> ExitCode {
    if json {
        print_json(err, &failure_envelope(error, Some(operation)));
    } else {
        let prefix = pick(locale, "错误", "error");
        let _ = writeln!(
            err,
            "{prefix}: {}: {}",
            error.code().as_str(),
            error.message()
        );
    }
    exit_code_for(error)
}

pub(super) fn dispatch(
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
        Command::Memory(MemoryCommand::ClearBehavior(args)) => {
            handle_memory_clear_behavior(args, core, json, out)
        }
        Command::Entities(EntitiesCommand::Search(args)) => {
            handle_entities_search(args, core, json, out)
        }
        Command::Models(ModelCommand::Status) => handle_models_status(core, json, out),
        Command::Models(ModelCommand::List) => handle_models_list(core, json, out),
        Command::Models(ModelCommand::Download(args)) => {
            handle_models_download(args, core, json, out)
        }
        Command::Models(ModelCommand::Import(args)) => handle_models_import(args, core, json, out),
        Command::Models(ModelCommand::Use(args)) => handle_models_use(args, core, json, out),
        Command::Subscription(SubscriptionCommand::List) => {
            handle_subscription_list(core, json, out)
        }
        Command::Subscription(SubscriptionCommand::Discover(args)) => {
            handle_subscription_discover(args, core, json, out, stdin)
        }
        Command::Subscription(SubscriptionCommand::Test(args)) => {
            handle_subscription_test(args, core, json, out, stdin)
        }
        Command::Subscription(SubscriptionCommand::Add(args)) => {
            handle_subscription_add(args.as_ref(), core, json, out, stdin)
        }
        Command::Subscription(SubscriptionCommand::AddEmail(args)) => {
            handle_subscription_add_email(args.as_ref(), core, json, out, stdin)
        }
        Command::Subscription(SubscriptionCommand::AddWebpage(args)) => {
            handle_subscription_add_webpage(args.as_ref(), core, json, out, stdin)
        }
        Command::Subscription(SubscriptionCommand::AddMaildir(args)) => {
            handle_subscription_add_maildir(args.as_ref(), core, json, out)
        }
        Command::Subscription(SubscriptionCommand::Sync(args)) => {
            handle_subscription_sync(args, core, json, out)
        }
        Command::Subscription(SubscriptionCommand::Enable(args)) => {
            handle_subscription_set_enabled(args, true, core, json, out)
        }
        Command::Subscription(SubscriptionCommand::Disable(args)) => {
            handle_subscription_set_enabled(args, false, core, json, out)
        }
        Command::Subscription(SubscriptionCommand::Remove(args)) => {
            handle_subscription_remove(args, core, json, out)
        }
        Command::Subscription(SubscriptionCommand::Runs(args)) => {
            handle_subscription_runs(args, core, json, out)
        }
        Command::Subscription(SubscriptionCommand::ImportOpml(args)) => {
            handle_subscription_import_opml(args, core, json, out, stdin)
        }
        Command::Subscription(SubscriptionCommand::ExportOpml(args)) => {
            handle_subscription_export_opml(args, core, json, out)
        }
        Command::Subscription(SubscriptionCommand::Digest(args)) => {
            handle_subscription_digest(args, core, json, out)
        }
        // `mcp serve` is intercepted before the core opens: the MCP stdio
        // transport owns the process stdio and opens its own core. Reaching this
        // arm would be an internal wiring bug, never a user-facing path.
        Command::Mcp(McpCommand::Serve(_)) => Err(IwError::internal(
            "MCP stdio must be served before the core opens",
        )),
        Command::NativeHost(_) => Err(IwError::internal(
            "Native Messaging host must be served before the core opens",
        )),
    }
}

// ----------------------------------------------------------------------
// MCP stdio server (transport and lifecycle live in `mcp_server`)
// ----------------------------------------------------------------------

/// Build the session policy and serve the MCP stdio transport.
///
/// The MCP protocol owns the process's real stdin/stdout; the CLI's injectable
/// writers cannot carry the JSON-RPC frames, so tests drive the real
/// `inflow` binary (see `tests/mcp_stdio.rs`).
pub(super) fn serve_mcp_command(
    data_dir: Option<&std::path::Path>,
    args: &McpServeArgs,
) -> Result<(), IwError> {
    let policy = args.policy()?;
    crate::mcp_server::serve_stdio(data_dir, policy)
}
