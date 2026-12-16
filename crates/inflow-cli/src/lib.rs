//! inflow command-line interface over the embedded [`inflow_core::IwCore`].
//!
//! The crate is split so the binary entry point stays trivial and the whole
//! command surface is testable in-process:
//!
//! * [`contracts`] — stable JSON envelopes and process exit-code mapping;
//! * [`cli`] — clap command tree, dispatch and human/JSON presentation;
//! * [`mcp`] — MCP capability policy, permission-checked tool layer and output
//!   budget (transport independent);
//! * [`mcp_server`] — the official `rmcp` stdio server and its lifecycle.

pub mod cli;
pub mod contracts;
pub mod mcp;
pub mod mcp_server;

pub use cli::{run_cli, run_cli_with_io, run_mcp_stdio_if_requested, run_native_host_if_requested};
pub use contracts::{
    error_envelope, exit_code_for, failure_envelope, generic_failure_envelope, pending_job_hint,
    success_envelope, ExitCode,
};
pub use mcp::{
    McpFlags, McpPolicy, MemoryScope, INFO_TOOL_NAMES, MEMORY_READ_SCOPE, MEMORY_TOOL_NAMES,
    MEMORY_WRITE_SCOPE,
};
