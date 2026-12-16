//! inflow CLI/MCP entry point; business work stays behind IwCore.

use std::ffi::OsString;
use std::io::Write;

fn main() {
    let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    // Native Messaging uses raw binary length-prefixed framing on stdio before
    // any text-mode stream wrappers or CLI stdout locks are taken.
    if let Some(code) = inflow_cli::run_native_host_if_requested(&argv) {
        std::process::exit(code.as_i32());
    }
    // The MCP stdio transport owns the process stdio: resolve `mcp serve` before
    // locking stdin/stdout/stderr, otherwise the transport's blocking threads
    // would contend on the Rust stdio locks.
    if let Some(code) = inflow_cli::run_mcp_stdio_if_requested(&argv) {
        std::process::exit(code.as_i32());
    }
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    let code = inflow_cli::run_cli(argv, &mut stdout, &mut stderr);
    let _ = stdout.flush();
    let _ = stderr.flush();
    std::process::exit(code.as_i32());
}
