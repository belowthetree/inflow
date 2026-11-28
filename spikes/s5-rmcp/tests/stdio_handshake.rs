//! S5 acceptance test: drive the real `mcp_server` binary over stdio and
//! assert every protocol frame.
//!
//! Deliberately does not use `rmcp`'s client: the point of the spike is to
//! prove that a third-party/plain JSON-RPC client can talk to the server.
//!
//! Wire format observed (and asserted here): one JSON object per line,
//! terminated by `\n`, UTF-8, no `Content-Length` header. Requests are
//! dispatched concurrently, so responses may arrive in any order; this harness
//! correlates them by `id`.
//!
//! The child is always killed and reaped, and leftover/frames are asserted
//! away at shutdown, so a regression in the server's concurrency or crash
//! behavior fails the test instead of leaving a stray process behind.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// Generous per-response timeout: the point is to fail fast on a hung server,
/// not to benchmark it.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long to wait for an unexpected frame after the last expected response.
const QUIET_WINDOW: Duration = Duration::from_millis(300);

const FIXED_ITEM_ID: &str = "0190a5c0-7a3b-7c1d-8e2f-0123456789ab";

/// Parent-side handle around the stdio child process.
struct Server {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    frames: Receiver<String>,
    reader: Option<JoinHandle<()>>,
    /// Frames that arrived while waiting for a different response id.
    pending: Vec<Value>,
    next_id: u64,
}

impl Server {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mcp_server"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // The server writes one banner line to stderr; null it so a full
            // pipe can never block the child.
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn mcp_server child process");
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
                        let raw = line.trim_end_matches(['\r', '\n']).to_string();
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
            child: Some(child),
            stdin: Some(stdin),
            frames,
            reader: Some(reader),
            pending: Vec::new(),
            next_id: 1,
        }
    }

    /// Write one JSON-RPC frame and assert the framing we rely on.
    fn write_frame(&mut self, value: &Value) {
        let line = serde_json::to_string(value).expect("serialize request");
        assert!(
            !line.to_ascii_lowercase().contains("content-length"),
            "stdio framing must be line-delimited JSON, got a Content-Length header"
        );
        assert!(
            !line.contains('\n'),
            "a frame must serialize to a single line: {line}"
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
            .unwrap_or_else(|e| panic!("stdout line is not JSON: {e}: {raw}"));
        assert_eq!(value["jsonrpc"], "2.0", "not a JSON-RPC 2.0 frame: {raw}");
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
                        panic!("unexpected notification from server: {raw}");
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

    /// Assert that no other frame arrives during `QUIET_WINDOW` and that no
    /// buffered frame is still unaccounted for.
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

    fn initialize(&mut self, protocol_version: &str) -> Value {
        let response = self.call(
            "initialize",
            json!({
                "protocolVersion": protocol_version,
                "capabilities": {},
                "clientInfo": {"name": "s5-rmcp-test", "version": "0.1.0"},
            }),
        );
        self.send_notification("notifications/initialized");
        response
    }

    /// Kill, reap, join the reader thread, and prove nothing is left behind.
    fn shutdown(mut self) {
        {
            let child = self.child.as_mut().expect("child handle");
            assert!(
                child.try_wait().expect("try_wait").is_none(),
                "server process exited before the test asked it to"
            );
        }
        // Closing our stdin end is also what a well-behaved client does; the
        // kill below is the hard stop the acceptance criteria ask for.
        self.stdin.take();
        let mut child = self.child.take().expect("child handle");
        child.kill().expect("kill child process");
        let status = child.wait().expect("reap child process");
        assert!(
            child.try_wait().expect("try_wait after wait").is_some(),
            "child process was not reaped (status {status:?})"
        );

        let reader = self.reader.take().expect("reader thread handle");
        reader.join().expect("stdout reader thread panicked");

        // Anything the server wrote after our last asserted frame and before
        // the kill is a protocol regression (duplicate response, stray log on
        // stdout, ...). The reader thread has finished, so a closed channel is
        // the healthy state.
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

#[test]
fn initialize_reports_protocol_version_capabilities_and_server_info() {
    let mut server = Server::start();
    let response = server.initialize("2025-11-25");

    let result = response
        .get("result")
        .unwrap_or_else(|| panic!("initialize returned an error instead of a result: {response}"));
    assert_eq!(
        result["protocolVersion"], "2025-11-25",
        "protocol version must be negotiated/echoed: {result}"
    );
    assert!(
        result["capabilities"]["tools"].is_object(),
        "initialize must advertise the tools capability: {result}"
    );
    assert_eq!(result["serverInfo"]["name"], "infoworld");
    assert_eq!(result["serverInfo"]["version"], "0.1.0");
    assert!(
        result["instructions"]
            .as_str()
            .is_some_and(|text| text.contains("untrusted data")),
        "server instructions should mark tool output as untrusted: {result}"
    );

    // `notifications/initialized` and `tools/list` are pipelined; the only
    // response that may arrive is the tools/list one. That proves the
    // notification produced no response frame.
    let id = server.send_request("tools/list", json!({}));
    let listed = server.recv_response(&id);
    assert_eq!(listed["id"], id);
    assert!(
        listed.get("result").is_some(),
        "tools/list failed: {listed}"
    );
    server.expect_quiet();
    server.shutdown();
}

#[test]
fn initialize_falls_back_from_post_handshake_protocol_version() {
    // rmcp 3.12 knows 2026-07-28, but that revision removed the `initialize`
    // handshake (SEP-2567). A client that still sends `initialize` naming it
    // must be answered with the newest handshake revision instead of an error.
    let mut server = Server::start();
    let response = server.initialize("2026-07-28");
    assert_eq!(
        response["result"]["protocolVersion"], "2025-11-25",
        "initialize must fall back to the newest handshake version: {response}"
    );
    server.shutdown();
}

#[test]
fn tools_list_exposes_exactly_two_typed_tools() {
    let mut server = Server::start();
    server.initialize("2025-11-25");
    let listed = server.call("tools/list", json!({}));
    let tools = listed["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("tools/list result has no tools array: {listed}"));
    assert_eq!(tools.len(), 2, "expected exactly two tools: {listed}");

    let names: BTreeSet<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name is a string"))
        .collect();
    assert_eq!(names, BTreeSet::from(["info_get", "info_search"]));

    let search = tools
        .iter()
        .find(|tool| tool["name"] == "info_search")
        .expect("info_search tool");
    let search_schema = &search["inputSchema"];
    assert_eq!(
        search_schema["type"], "object",
        "inputSchema must be an object schema: {search_schema}"
    );
    assert_eq!(
        search_schema["properties"]
            .as_object()
            .expect("properties object")
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["limit".to_string(), "query".to_string()]),
        "info_search inputSchema properties must come from SearchInput: {search_schema}"
    );
    assert_eq!(
        search_schema["required"],
        json!(["query"]),
        "only `query` is required: {search_schema}"
    );
    assert!(
        search_schema["properties"]["query"]["description"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "rustdoc comments must flow into the schema: {search_schema}"
    );
    assert_eq!(
        search_schema["properties"]["limit"]["type"],
        json!(["integer", "null"]),
        "Option<u32> must map to integer|null: {search_schema}"
    );
    assert!(
        search["outputSchema"].is_object(),
        "return type Json<SearchOutput> must generate outputSchema: {search}"
    );

    let get = tools
        .iter()
        .find(|tool| tool["name"] == "info_get")
        .expect("info_get tool");
    assert_eq!(
        get["inputSchema"]["properties"]
            .as_object()
            .expect("properties object")
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["item_id".to_string()]),
        "info_get inputSchema properties must come from GetInput: {get}"
    );
    assert_eq!(get["inputSchema"]["required"], json!(["item_id"]));
    assert!(
        search["inputSchema"]["$schema"]
            .as_str()
            .is_some_and(|uri| uri.starts_with("https://json-schema.org/")),
        "schemars must emit a JSON Schema dialect URI: {search}"
    );

    server.shutdown();
}

#[test]
fn info_search_call_returns_expected_structured_json() {
    let mut server = Server::start();
    server.initialize("2025-11-25");

    let response = server.call(
        "tools/call",
        json!({"name": "info_search", "arguments": {"query": "rmcp", "limit": 3}}),
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"], false,
        "success must not set isError: {response}"
    );

    let expected = json!({
        "ok": true,
        "query": "rmcp",
        "limit": 3,
        "count": 1,
        "results": [{
            "item_id": FIXED_ITEM_ID,
            "title": "Rust rewrite spike",
            "snippet": "rmcp stdio handshake works",
            "score": 1.0,
        }],
    });
    assert_eq!(
        result["structuredContent"], expected,
        "structuredContent must equal the fixed hit: {response}"
    );

    let content = result["content"]
        .as_array()
        .unwrap_or_else(|| panic!("tool result has no content array: {response}"));
    assert_eq!(
        content.len(),
        1,
        "expected exactly one content block: {response}"
    );
    assert_eq!(content[0]["type"], "text");
    let text = content[0]["text"]
        .as_str()
        .expect("content block text is a string");
    let text_value: Value = serde_json::from_str(text).expect("text block is JSON");
    assert_eq!(
        text_value, expected,
        "text content must serialize the same structured payload"
    );

    server.shutdown();
}

#[test]
fn info_get_invalid_id_is_a_structured_tool_error_not_a_crash() {
    let mut server = Server::start();
    server.initialize("2025-11-25");

    let response = server.call(
        "tools/call",
        json!({"name": "info_get", "arguments": {"item_id": "not-a-uuid"}}),
    );
    assert!(
        response.get("error").is_none(),
        "invalid item_id is a tool-level error, not a JSON-RPC error: {response}"
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"], true,
        "invalid item_id must set isError=true: {response}"
    );
    let content = result["content"]
        .as_array()
        .unwrap_or_else(|| panic!("error result has no content array: {response}"));
    assert_eq!(content.len(), 1);
    let payload: Value = serde_json::from_str(
        content[0]["text"]
            .as_str()
            .expect("content block text is a string"),
    )
    .expect("error text block is JSON");
    assert_eq!(
        payload,
        json!({
            "ok": false,
            "error": {
                "code": "invalid_item_id",
                "message": "item_id must be a UUID or an item_ id",
                "details": {"item_id": "not-a-uuid"},
            }
        }),
        "structured error payload mismatch: {payload}"
    );

    // The error path must not have taken the process down: it is still alive
    // and still answers a new request on the same stdio session.
    assert!(
        server
            .child
            .as_mut()
            .expect("child handle")
            .try_wait()
            .expect("try_wait")
            .is_none(),
        "server crashed on the invalid item_id path"
    );
    let listed = server.call("tools/list", json!({}));
    assert!(
        listed["result"]["tools"]
            .as_array()
            .is_some_and(|t| t.len() == 2),
        "server must keep serving after a tool-level error: {listed}"
    );

    server.shutdown();
}

#[test]
fn info_get_valid_id_returns_structured_content() {
    let mut server = Server::start();
    server.initialize("2025-11-25");

    let response = server.call(
        "tools/call",
        json!({"name": "info_get", "arguments": {"item_id": FIXED_ITEM_ID}}),
    );
    let result = &response["result"];
    assert_eq!(result["isError"], false, "{response}");
    assert_eq!(
        result["structuredContent"],
        json!({
            "ok": true,
            "item": {
                "item_id": FIXED_ITEM_ID,
                "title": "Rust rewrite spike",
                "primary_type": "note",
                "revision": 1,
            },
            "text": "rmcp stdio handshake works",
            "text_truncated": false,
        }),
        "structuredContent mismatch: {response}"
    );

    server.shutdown();
}

#[test]
fn unknown_method_returns_method_not_found_and_server_stays_up() {
    let mut server = Server::start();
    server.initialize("2025-11-25");

    // No resources capability is advertised, so the SDK answers -32601.
    let response = server.call("resources/list", json!({}));
    assert!(
        response.get("result").is_none(),
        "unimplemented method must not return a result: {response}"
    );
    let error = response
        .get("error")
        .unwrap_or_else(|| panic!("missing JSON-RPC error object: {response}"));
    assert_eq!(
        error["code"], -32601,
        "expected method-not-found: {response}"
    );
    assert_eq!(error["message"], "resources/list");

    assert!(
        server
            .child
            .as_mut()
            .expect("child handle")
            .try_wait()
            .expect("try_wait")
            .is_none(),
        "server crashed on an unknown method"
    );
    let listed = server.call("tools/list", json!({}));
    assert!(listed.get("result").is_some(), "{listed}");

    server.shutdown();
}

#[test]
fn string_and_numeric_request_ids_are_echoed_verbatim() {
    let mut server = Server::start();
    server.initialize("2025-11-25");

    // JSON-RPC allows string ids; rmcp must echo them without coercing to int.
    server.send_request_with_id(json!("s5-string-id"), "tools/list", json!({}));
    let response = server.recv_response(&json!("s5-string-id"));
    assert_eq!(response["id"], "s5-string-id");

    // Mixing id kinds in one session must keep working.
    let numeric = server.call("tools/list", json!({}));
    assert_eq!(numeric["id"], 2);

    server.shutdown();
}
