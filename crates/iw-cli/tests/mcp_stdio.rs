//! Real-binary MCP stdio acceptance tests.
//!
//! The server is a child process (`infoworld --data-dir <temp> --json mcp serve
//! --stdio`) driven with hand-written newline-delimited JSON-RPC frames, exactly
//! like an external MCP client would. The harness asserts the wire contract:
//!
//! * every stdout line is one JSON-RPC 2.0 object (no `Content-Length`, no CR,
//!   no business text) - `--json` must not leak a CLI envelope onto stdout;
//! * `initialize`, `tools/list`, `tools/call`, unknown methods and string ids;
//! * the four memory tools appear only for an explicit `memory:read` grant;
//! * default-deny write/ask/memory responses are structured successes;
//! * a clean stdin EOF shuts the process down (exit code 0, core closed).
//!
//! Requests are dispatched concurrently by `rmcp`, so responses are correlated
//! by id instead of assuming FIFO order.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use iw_testkit::TempDataDir;
use serde_json::{json, Value};

/// Per-response timeout: fail fast on a hung server, never benchmark.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long to wait for an unexpected frame after the last expected response.
const QUIET_WINDOW: Duration = Duration::from_millis(300);

/// How long the process may take to exit after stdin EOF.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

const INFO_TOOLS: [&str; 6] = [
    "info_search",
    "info_ask",
    "info_job_status",
    "info_get",
    "info_update",
    "info_capture",
];

const MEMORY_TOOLS: [&str; 4] = [
    "memory_status",
    "memory_overview",
    "memory_find",
    "memory_read",
];

/// Parent-side handle around the stdio child process.
struct Server {
    _dir: TempDataDir,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    frames: Receiver<String>,
    reader: Option<JoinHandle<()>>,
    /// Frames that arrived while waiting for a different response id.
    pending: Vec<Value>,
    next_id: u64,
}

impl Server {
    fn start(extra_args: &[&str]) -> Self {
        Self::start_with(extra_args, &[])
    }

    fn start_with(extra_args: &[&str], environment: &[(&str, &str)]) -> Self {
        let dir = TempDataDir::new();
        let mut command = Command::new(env!("CARGO_BIN_EXE_infoworld"));
        command
            .arg("--data-dir")
            .arg(dir.path())
            .arg("--json")
            .arg("mcp")
            .arg("serve")
            .arg("--stdio");
        for argument in extra_args {
            command.arg(argument);
        }
        for (name, value) in environment {
            command.env(name, value);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // The server writes no stdout besides the protocol; stderr is not
            // part of the assertions and is nulled so a full pipe cannot block.
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the infoworld MCP child process");
        let stdin = child.stdin.take().expect("child stdin");
        let stdout = child.stdout.take().expect("child stdout");
        let (tx, frames): (Sender<String>, Receiver<String>) = mpsc::channel();
        let reader = thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match stdout.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let raw = line.trim_end_matches(['\r', '\n']).to_owned();
                        if raw.is_empty() {
                            continue;
                        }
                        if tx.send(raw).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            _dir: dir,
            child: Some(child),
            stdin: Some(stdin),
            frames,
            reader: Some(reader),
            pending: Vec::new(),
            next_id: 1,
        }
    }

    /// Write one JSON-RPC frame and assert the line-delimited framing contract.
    fn write_frame(&mut self, value: &Value) {
        let line = serde_json::to_string(value).expect("serialize request");
        assert!(
            !line.to_ascii_lowercase().contains("content-length"),
            "stdio framing must be line-delimited JSON: {line}"
        );
        assert!(
            !line.contains('\n') && !line.contains('\r'),
            "a frame must be one line: {line}"
        );
        let stdin = self.stdin.as_mut().expect("child stdin still open");
        writeln!(stdin, "{line}").expect("write request frame");
        stdin.flush().expect("flush request frame");
    }

    fn send_request_with_id(&mut self, id: Value, method: &str, params: Value) {
        self.write_frame(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
    }

    fn send_request(&mut self, method: &str, params: Value) -> Value {
        let id = json!(self.next_id);
        self.next_id += 1;
        self.send_request_with_id(id.clone(), method, params);
        id
    }

    fn send_notification(&mut self, method: &str) {
        self.write_frame(&json!({"jsonrpc": "2.0", "method": method}));
    }

    fn parse_frame(raw: &str) -> Value {
        assert!(
            !raw.to_ascii_lowercase().contains("content-length"),
            "stdio framing must be line-delimited JSON, got: {raw}"
        );
        assert!(
            !raw.contains('\r'),
            "frames must not carry CR; got: {raw:?}"
        );
        let value: Value = serde_json::from_str(raw)
            .unwrap_or_else(|error| panic!("stdout line is not JSON ({error}): {raw}"));
        assert_eq!(
            value["jsonrpc"], "2.0",
            "stdout must only carry JSON-RPC frames: {raw}"
        );
        value
    }

    /// Receive the response whose `id` equals `id`, buffering other ids.
    fn recv_response(&mut self, id: &Value) -> Value {
        if let Some(index) = self.pending.iter().position(|frame| &frame["id"] == id) {
            return self.pending.remove(index);
        }
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!("timed out after {RESPONSE_TIMEOUT:?} waiting for response id {id}");
            }
            match self.frames.recv_timeout(remaining) {
                Ok(raw) => {
                    let frame = Self::parse_frame(&raw);
                    if &frame["id"] == id {
                        return frame;
                    }
                    if frame["id"].is_null() && frame.get("method").is_some() {
                        panic!("unexpected server notification: {raw}");
                    }
                    self.pending.push(frame);
                }
                Err(RecvTimeoutError::Timeout) => {
                    panic!("timed out after {RESPONSE_TIMEOUT:?} waiting for response id {id}");
                }
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("server closed stdout (crashed?) while waiting for response id {id}")
                }
            }
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.send_request(method, params);
        let response = self.recv_response(&id);
        assert_eq!(response["id"], id, "response id mismatch: {response}");
        response
    }

    /// Assert that no other frame arrives during `QUIET_WINDOW`.
    fn expect_quiet(&mut self) {
        assert!(
            self.pending.is_empty(),
            "unexpected buffered frames: {:?}",
            self.pending
        );
        match self.frames.recv_timeout(QUIET_WINDOW) {
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                panic!("server closed stdout during the quiet window")
            }
            Ok(raw) => panic!("unexpected extra frame from server: {raw}"),
        }
    }

    fn initialize(&mut self) -> Value {
        let response = self.call(
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "iw-cli-mcp-test", "version": "0.1.0"},
            }),
        );
        self.send_notification("notifications/initialized");
        response
    }

    fn assert_alive(&mut self) {
        assert!(
            self.child
                .as_mut()
                .expect("child handle")
                .try_wait()
                .expect("try_wait")
                .is_none(),
            "server process exited unexpectedly"
        );
    }

    fn listed_tool_names(&mut self) -> BTreeSet<String> {
        let listed = self.call("tools/list", json!({}));
        assert!(listed.get("error").is_none(), "tools/list failed: {listed}");
        listed["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("tools/list result has no tools array: {listed}"))
            .iter()
            .map(|tool| {
                tool["name"]
                    .as_str()
                    .expect("tool name is a string")
                    .to_owned()
            })
            .collect()
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        let response = self.call("tools/call", json!({"name": name, "arguments": arguments}));
        assert!(
            response.get("error").is_none(),
            "{name} returned a JSON-RPC error instead of a tool result: {response}"
        );
        let result = response["result"].clone();
        assert_eq!(
            result["isError"], false,
            "structured refusals stay successful tool results: {response}"
        );
        assert!(
            result["structuredContent"].is_object(),
            "a structured tool result is required: {response}"
        );
        result["structuredContent"].clone()
    }

    fn call_tool_ok(&mut self, name: &str, arguments: Value) -> Value {
        let payload = self.call_tool(name, arguments);
        assert_eq!(payload["ok"], true, "{name} failed: {payload}");
        payload
    }

    fn call_tool_error(&mut self, name: &str, arguments: Value) -> Value {
        let payload = self.call_tool(name, arguments);
        assert_eq!(
            payload["ok"], false,
            "{name} unexpectedly succeeded: {payload}"
        );
        payload["error"].clone()
    }

    /// Close stdin (clean client shutdown), reap the process, and assert that
    /// it exited successfully without leaving unasserted stdout frames behind.
    fn shutdown(mut self) {
        self.assert_alive();
        self.stdin.take();
        let mut child = self.child.take().expect("child handle");
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        let status = loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                break status;
            }
            if Instant::now() > deadline {
                child.kill().expect("kill the hung MCP server");
                panic!("MCP server did not exit after stdin EOF");
            }
            thread::sleep(Duration::from_millis(20));
        };
        assert!(
            status.success(),
            "MCP server must exit cleanly on stdin EOF, got {status:?}"
        );
        let reader = self.reader.take().expect("reader thread handle");
        reader.join().expect("stdout reader thread panicked");
        let leftovers: Vec<String> = self.frames.try_iter().collect();
        assert!(
            leftovers.is_empty(),
            "server left unasserted frames behind: {leftovers:?}"
        );
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

// ----------------------------------------------------------------------
// Handshake and registration
// ----------------------------------------------------------------------

#[test]
fn initialize_reports_protocol_capabilities_and_trust_boundary() {
    let mut server = Server::start(&[]);
    let response = server.initialize();
    let result = response
        .get("result")
        .unwrap_or_else(|| panic!("initialize returned an error: {response}"));
    assert_eq!(result["protocolVersion"], "2025-11-25");
    assert!(result["capabilities"]["tools"].is_object());
    assert_eq!(result["serverInfo"]["name"], "infoworld");
    assert_eq!(result["serverInfo"]["version"], "0.1.0");
    assert!(
        result["instructions"]
            .as_str()
            .is_some_and(|text| text.contains("untrusted data")),
        "instructions must mark content as untrusted data: {result}"
    );

    // The initialized notification produces no response frame.
    let id = server.send_request("tools/list", json!({}));
    let listed = server.recv_response(&id);
    assert!(listed.get("result").is_some());
    server.expect_quiet();
    server.shutdown();
}

#[test]
fn default_policy_exposes_only_the_six_info_tools() {
    let mut server = Server::start(&[]);
    server.initialize();
    let names = server.listed_tool_names();
    assert_eq!(
        names,
        INFO_TOOLS.iter().map(|name| (*name).to_owned()).collect()
    );
    for memory_tool in MEMORY_TOOLS {
        assert!(
            !names.contains(memory_tool),
            "{memory_tool} must stay hidden"
        );
    }

    let listed = server.call("tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    let capture = tools
        .iter()
        .find(|tool| tool["name"] == "info_capture")
        .expect("info_capture definition");
    let properties: BTreeSet<String> = capture["inputSchema"]["properties"]
        .as_object()
        .expect("inputSchema properties")
        .keys()
        .cloned()
        .collect();
    assert_eq!(
        properties,
        ["text", "url", "title", "security_level"]
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    );
    for forbidden in ["path", "command", "sql", "delete", "file"] {
        assert!(!properties.contains(forbidden));
    }
    server.shutdown();
}

#[test]
fn memory_read_scope_registers_all_ten_tools() {
    let mut server = Server::start(&["--allow-memory-read"]);
    server.initialize();
    let names = server.listed_tool_names();
    assert_eq!(names.len(), 10);
    for name in INFO_TOOLS.iter().chain(MEMORY_TOOLS.iter()) {
        assert!(names.contains(*name), "missing {name}: {names:?}");
    }

    let listed = server.call("tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    let read = tools
        .iter()
        .find(|tool| tool["name"] == "memory_read")
        .expect("memory_read definition");
    let properties: BTreeSet<String> = read["inputSchema"]["properties"]
        .as_object()
        .expect("inputSchema properties")
        .keys()
        .cloned()
        .collect();
    assert_eq!(
        properties,
        ["ref", "offset", "limit"]
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    );
    assert!(!properties.contains("audience"));
    server.shutdown();
}

#[test]
fn environment_grants_match_the_flag_grants() {
    let mut server = Server::start_with(
        &[],
        &[
            ("INFOWORLD_MCP_ALLOW_WRITE", "TRUE"),
            ("INFOWORLD_MCP_ALLOW_ASK", "yes"),
            ("INFOWORLD_MCP_ALLOW_MEMORY_READ", "1"),
        ],
    );
    server.initialize();
    let names = server.listed_tool_names();
    assert_eq!(names.len(), 10);
    let captured = server.call_tool_ok(
        "info_capture",
        json!({"text": "captured through the environment grant"}),
    );
    assert_eq!(captured["captured"], "text");
    server.shutdown();
}

// ----------------------------------------------------------------------
// Default deny and structured errors
// ----------------------------------------------------------------------

#[test]
fn default_denials_are_structured_and_keep_the_server_alive() {
    let mut server = Server::start(&[]);
    server.initialize();

    let write = server.call_tool_error("info_capture", json!({"text": "denied"}));
    assert_eq!(write["code"], "write_not_allowed");
    assert_eq!(write["details"]["operation"], "info_capture");
    assert_eq!(write["details"]["scope"], "write");

    let ask = server.call_tool_error("info_ask", json!({"question": "anything"}));
    assert_eq!(ask["code"], "ask_not_allowed");

    let update = server.call_tool_error(
        "info_update",
        json!({"item_id": "00000000-0000-0000-0000-000000000000", "expected_revision": 1}),
    );
    assert_eq!(update["code"], "write_not_allowed");

    let get = server.call_tool_error(
        "info_get",
        json!({"item_id": "00000000-0000-0000-0000-000000000000"}),
    );
    assert_eq!(get["code"], "item_not_found");
    assert_eq!(get["operation"], "info_get");

    // A memory tool that was never registered is still refused explicitly if
    // the client calls it by name.
    let memory = server.call_tool_error("memory_status", json!({}));
    assert_eq!(memory["code"], "memory_scope_not_allowed");
    assert_eq!(memory["details"]["scope"], "memory:read");

    server.assert_alive();
    assert_eq!(server.listed_tool_names().len(), 6);
    server.shutdown();
}

#[test]
fn invalid_arguments_and_unknown_methods_are_handled_without_a_crash() {
    let mut server = Server::start(&["--allow-write"]);
    server.initialize();
    server.call_tool_ok("info_capture", json!({"text": "argument probe"}));

    // Domain-level invalid argument: a structured validation envelope.
    let limit = server.call_tool_error("info_search", json!({"query": "arg", "limit": 0}));
    assert_eq!(limit["code"], "validation_error");
    assert_eq!(limit["details"]["field"], "limit");

    let blank = server.call_tool_error("info_search", json!({"query": "   "}));
    assert_eq!(blank["code"], "invalid_query");

    // Wrong JSON type: rmcp rejects the parameters as a tool-level error, not
    // a process crash and not a CLI envelope on stdout.
    let response = server.call(
        "tools/call",
        json!({"name": "info_search", "arguments": {"query": 42}}),
    );
    assert!(
        response.get("error").is_none(),
        "argument deserialization is a tool error: {response}"
    );
    assert_eq!(response["result"]["isError"], true);
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .expect("tool error text");
    assert!(
        text.contains("failed to deserialize parameters"),
        "unexpected tool error: {text}"
    );

    // Unknown tool name is a protocol-level invalid-params error.
    let unknown_tool = server.call(
        "tools/call",
        json!({"name": "no_such_tool", "arguments": {}}),
    );
    let error = unknown_tool
        .get("error")
        .unwrap_or_else(|| panic!("unknown tool must be a JSON-RPC error: {unknown_tool}"));
    assert_eq!(error["code"], -32602);

    // Unimplemented method (-32601) keeps the session usable.
    let unknown = server.call("resources/list", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);
    assert_eq!(unknown["error"]["message"], "resources/list");

    server.assert_alive();
    assert_eq!(server.listed_tool_names().len(), 6);
    server.shutdown();
}

#[test]
fn string_and_numeric_request_ids_are_echoed_verbatim() {
    let mut server = Server::start(&[]);
    server.initialize();
    server.send_request_with_id(json!("mcp-string-id"), "tools/list", json!({}));
    let response = server.recv_response(&json!("mcp-string-id"));
    assert_eq!(response["id"], "mcp-string-id");
    let numeric = server.call("tools/list", json!({}));
    assert_eq!(numeric["id"], 2);
    server.shutdown();
}

// ----------------------------------------------------------------------
// Full info/memory round trip over stdio
// ----------------------------------------------------------------------

#[test]
fn write_search_get_update_ask_and_job_status_round_trip() {
    let mut server = Server::start(&["--allow-write", "--allow-ask"]);
    server.initialize();

    let captured = server.call_tool_ok(
        "info_capture",
        json!({"text": "stdio readable alpha body", "title": "Stdio Alpha"}),
    );
    assert_eq!(captured["captured"], "text");
    let item_id = captured["item_id"]
        .as_str()
        .expect("captured item id")
        .to_owned();
    assert_eq!(captured["item"]["title"], "Stdio Alpha");

    let found = server.call_tool_ok("info_search", json!({"query": "alpha"}));
    assert_eq!(found["count"], 1);
    assert_eq!(found["results"][0]["item_id"], item_id.as_str());
    assert_eq!(found["mode"], "hybrid");

    let detail = server.call_tool_ok("info_get", json!({"item_id": item_id}));
    assert_eq!(detail["item"]["title"], "Stdio Alpha");
    assert_eq!(detail["document"]["text"], "stdio readable alpha body");
    assert_eq!(detail["document"]["text_truncated"], false);

    let updated = server.call_tool_ok(
        "info_update",
        json!({"item_id": item_id, "expected_revision": 1, "title": "Stdio Alpha 2"}),
    );
    assert_eq!(updated["revision"], 2);
    assert_eq!(updated["item"]["title"], "Stdio Alpha 2");
    let stale = server.call_tool_error(
        "info_update",
        json!({"item_id": item_id, "expected_revision": 1, "title": "stale"}),
    );
    assert_eq!(stale["code"], "revision_conflict");

    let asked = server.call_tool_ok("info_ask", json!({"question": "alpha"}));
    assert_eq!(asked["mode"], "extractive");

    let jobs = server.call_tool_ok("info_job_status", json!({"item_id": item_id}));
    assert_eq!(jobs["ok"], true);
    assert!(
        jobs["jobs"].as_array().is_some_and(|jobs| !jobs.is_empty()),
        "capture must enqueue a job: {jobs}"
    );

    server.shutdown();
}

#[test]
fn memory_tools_round_trip_over_stdio() {
    let mut server = Server::start(&["--allow-memory-read"]);
    server.initialize();

    let status = server.call_tool_ok("memory_status", json!({}));
    assert!(status["schema_version"].is_number());
    assert!(status["jobs"].is_object());

    let overview = server.call_tool_ok("memory_overview", json!({}));
    assert_eq!(overview["read_mode"], "snapshot");
    assert_eq!(overview["audience"], "local");

    let found = server.call_tool_ok("memory_find", json!({"query": "nothing stored"}));
    assert_eq!(found["count"], 0);
    assert_eq!(found["audience"], "local");

    let invalid = server.call_tool_error(
        "memory_read",
        json!({"ref": "iwmem1.unknown", "offset": 0, "limit": 2000}),
    );
    assert_eq!(invalid["code"], "memory_invalid_ref");

    let bounded = server.call_tool_error("memory_find", json!({"limit": 101}));
    assert_eq!(bounded["code"], "validation_error");
    assert_eq!(bounded["details"]["field"], "limit");

    server.shutdown();
}

#[test]
fn no_read_hides_reads_but_keeps_explicit_writes() {
    let mut server = Server::start(&["--no-read", "--allow-write"]);
    server.initialize();
    assert_eq!(server.listed_tool_names().len(), 6);

    let captured = server.call_tool_ok("info_capture", json!({"text": "write only"}));
    assert_eq!(captured["captured"], "text");

    let search = server.call_tool_error("info_search", json!({"query": "write"}));
    assert_eq!(search["code"], "read_not_allowed");
    let get = server.call_tool_error("info_get", json!({"item_id": captured["item_id"]}));
    assert_eq!(get["code"], "read_not_allowed");

    server.shutdown();
}

// ----------------------------------------------------------------------
// Policy validation before the transport starts
// ----------------------------------------------------------------------

#[test]
fn invalid_policy_flags_fail_before_the_transport_with_clean_stdout() {
    let dir = TempDataDir::new();
    let output = Command::new(env!("CARGO_BIN_EXE_infoworld"))
        .arg("--data-dir")
        .arg(dir.path())
        .arg("--json")
        .arg("mcp")
        .arg("serve")
        .arg("--stdio")
        .arg("--max-output-chars")
        .arg("100")
        .stdin(Stdio::null())
        .output()
        .expect("run the infoworld binary");
    assert_eq!(
        output.status.code(),
        Some(4),
        "validation failure exit code"
    );
    assert!(
        output.stdout.is_empty(),
        "stdout is the MCP transport; a startup failure must not write it: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let error: Value = serde_json::from_slice(&output.stderr)
        .unwrap_or_else(|parse| panic!("stderr must be a JSON envelope: {parse}"));
    assert_eq!(error["ok"], false);
    assert_eq!(error["error"]["code"], "validation_error");
    assert_eq!(error["error"]["operation"], "mcp serve");
    assert_eq!(error["error"]["details"]["field"], "max_output_chars");
}
