//! Integration tests for the replaceable synchronous HTTP transport.
//!
//! Every case runs against a scripted loopback `TcpListener` (never the real
//! internet) and asserts the exact request or a stable scrubbed error. The
//! production transport is the only component that opens sockets here; the
//! embedding provider tests inject their own transport or reuse this server.

mod support;

use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use inflow_domain::error::ErrorCode;
use inflow_rag::http::{
    HttpRequest, HttpTransport, ReqwestTransport, MAX_HTTP_BODY_BYTES, MAX_STREAM_BYTES,
    MAX_STREAM_LINE_CHARS, USER_AGENT,
};
use serde_json::{json, Value};
use support::{MockResponse, MockServer};

fn transport() -> ReqwestTransport {
    ReqwestTransport::new().expect("build a loopback HTTP transport")
}

fn rendered(error: &inflow_domain::error::IwError) -> String {
    format!(
        "{} {}",
        error.message(),
        Value::Object(error.details().clone())
    )
}

#[test]
fn get_json_sends_the_method_path_and_fixed_user_agent() {
    let server = MockServer::new(vec![MockResponse::json(
        200,
        "{\"object\":\"list\",\"data\":[]}",
    )]);
    let request =
        HttpRequest::get(server.url("/v1/models"), 12.5).with_header("X-Trace", "trace-1");

    let decoded = transport()
        .get_json(&request)
        .expect("decode the models JSON");

    assert_eq!(decoded.get("object").and_then(Value::as_str), Some("list"));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method(), "GET");
    assert_eq!(requests[0].path(), "/v1/models");
    assert_eq!(requests[0].header("user-agent"), Some(USER_AGENT));
    assert_eq!(requests[0].header("accept"), Some("application/json"));
    assert_eq!(requests[0].header("x-trace"), Some("trace-1"));
    assert!(!requests[0].has_body(), "a GET must not send a body");
}

#[test]
fn post_json_sends_the_exact_json_body_and_headers() {
    let server = MockServer::new(vec![MockResponse::json(200, "{\"ok\":true}")]);
    let body = json!({"model": "text-embedding-3-small", "input": ["one", "two"]});
    let request = HttpRequest::post(server.url("/v1/embeddings"), body.clone(), 30.0)
        .with_header("Authorization", "Bearer test-only-key");

    let decoded = transport()
        .post_json(&request)
        .expect("decode the embedding response");

    assert_eq!(decoded.get("ok").and_then(Value::as_bool), Some(true));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method(), "POST");
    assert_eq!(requests[0].path(), "/v1/embeddings");
    assert_eq!(requests[0].body_json(), body);
    assert!(requests[0].has_body());
    assert_eq!(requests[0].header("user-agent"), Some(USER_AGENT));
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer test-only-key")
    );
    assert!(
        requests[0]
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/json")),
        "JSON POST must announce its content type"
    );
}

#[test]
fn non_success_status_uses_a_stable_code_and_a_scrubbed_reason() {
    let server = MockServer::new(vec![MockResponse::json(
        503,
        "{\"error\":\"Authorization: Bearer sk-live-super-secret at C:\\\\Users\\\\Alice\\\\private.db\"}",
    )]);
    let error = transport()
        .get_json(&HttpRequest::get(server.url("/v1/models"), 10.0))
        .expect_err("HTTP 503 must fail");

    assert_eq!(error.code(), ErrorCode::ModelHttpError);
    assert_eq!(
        error.details().get("status").and_then(Value::as_u64),
        Some(503)
    );
    let rendered = rendered(&error);
    for secret in [
        "sk-live-super-secret",
        "Alice",
        "Users",
        "/v1/models",
        "127.0.0.1",
    ] {
        assert!(
            !rendered.contains(secret),
            "the error must not echo {secret:?}: {rendered}"
        );
    }

    let ordinary = MockServer::new(vec![MockResponse::json(502, "upstream unavailable")]);
    let error = transport()
        .get_json(&HttpRequest::get(ordinary.url("/v1/models"), 10.0))
        .expect_err("HTTP 502 must fail");
    assert_eq!(error.code(), ErrorCode::ModelHttpError);
    assert!(
        error.message().contains("upstream unavailable"),
        "a bounded ordinary reason stays useful: {}",
        error.message()
    );
}

#[test]
fn connection_failures_are_unreachable_and_do_not_echo_the_url() {
    let address = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("reserve a loopback port");
        listener.local_addr().expect("reserved address")
    };
    let url = format!("http://{address}/v1/embeddings");
    let error = transport()
        .post_json(&HttpRequest::post(url, json!({"model": "m"}), 10.0))
        .expect_err("a closed port must fail");
    assert_eq!(error.code(), ErrorCode::ModelHttpError);
    assert_eq!(
        error.details().get("reason").and_then(Value::as_str),
        Some("connection")
    );
    let rendered = rendered(&error);
    assert!(!rendered.contains(&address.to_string()));
    assert!(!rendered.contains("/v1/embeddings"));
}

#[test]
fn a_request_timeout_is_reported_without_a_payload() {
    let server = MockServer::new(vec![
        MockResponse::json(200, "{\"ok\":true}").with_header_delay(Duration::from_millis(500))
    ]);
    let error = transport()
        .get_json(&HttpRequest::get(server.url("/v1/models"), 0.05))
        .expect_err("the delayed response must time out");
    assert_eq!(error.code(), ErrorCode::ModelHttpError);
    assert_eq!(
        error.details().get("reason").and_then(Value::as_str),
        Some("timeout")
    );
    assert!(
        error.message().contains("timed out"),
        "unexpected timeout message: {}",
        error.message()
    );
}

#[test]
fn invalid_and_non_object_json_responses_are_rejected() {
    let server = MockServer::new(vec![
        MockResponse::json(200, "this is not json"),
        MockResponse::json(200, "[1, 2, 3]"),
    ]);
    let first = transport()
        .get_json(&HttpRequest::get(server.url("/v1/models"), 5.0))
        .expect_err("malformed JSON must fail");
    assert_eq!(first.code(), ErrorCode::ModelHttpError);
    assert!(
        first.message().contains("invalid JSON"),
        "{}",
        first.message()
    );

    let second = transport()
        .get_json(&HttpRequest::get(server.url("/v1/models"), 5.0))
        .expect_err("a non-object JSON value must fail");
    assert_eq!(second.code(), ErrorCode::ModelHttpError);
    assert!(
        second.message().contains("unexpected JSON"),
        "{}",
        second.message()
    );
}

#[test]
fn a_json_response_over_the_byte_cap_is_rejected() {
    let oversized = vec![b'x'; MAX_HTTP_BODY_BYTES + 1];
    let server = MockServer::new(vec![MockResponse::bytes(
        200,
        vec![oversized],
        Duration::ZERO,
    )]);
    let error = transport()
        .get_json(&HttpRequest::get(server.url("/v1/models"), 10.0))
        .expect_err("an oversized body must fail");
    assert_eq!(error.code(), ErrorCode::ModelHttpError);
    assert!(
        error.message().contains("too large"),
        "unexpected oversized message: {}",
        error.message()
    );
}

#[test]
fn invalid_requests_are_rejected_before_a_socket_is_opened() {
    let transport = transport();
    for (url, timeout) in [
        ("   ", 10.0),
        ("file:///C:/private/scan.png", 10.0),
        ("http://127.0.0.1:9/v1", 0.0),
        ("http://127.0.0.1:9/v1", f64::NAN),
    ] {
        let error = transport
            .get_json(&HttpRequest::get(url, timeout))
            .expect_err("an invalid request must fail");
        assert_eq!(error.code(), ErrorCode::ModelHttpError);
        assert!(!error.message().is_empty());
    }
}

#[test]
fn request_debug_is_log_safe() {
    let request = HttpRequest::post(
        "http://user:password@127.0.0.1:9/v1/private?token=abc",
        json!({"input": ["caller text"]}),
        10.0,
    )
    .with_header("Authorization", "Bearer header-secret");
    let rendered = format!("{request:?}");
    for secret in [
        "header-secret",
        "caller text",
        "password",
        "127.0.0.1",
        "/v1/private",
    ] {
        assert!(
            !rendered.contains(secret),
            "HttpRequest Debug must not contain {secret:?}: {rendered}"
        );
    }
    assert!(rendered.contains("POST"), "{rendered}");
}

#[test]
fn post_stream_delivers_lines_in_arrival_order_and_strips_crlf() {
    let server = MockServer::new(vec![MockResponse::bytes(
        200,
        vec![
            b"data: one\r\ndata: two\r\n".to_vec(),
            b"data: three".to_vec(),
        ],
        Duration::ZERO,
    )]);
    let mut lines: Vec<String> = Vec::new();
    let request = HttpRequest::post(
        server.url("/v1/chat/completions"),
        json!({"stream": true}),
        10.0,
    );

    transport()
        .post_stream(&request, &mut |line| lines.push(line.to_owned()), &|| false)
        .expect("stream three lines");

    assert_eq!(lines, vec!["data: one", "data: two", "data: three"]);
}

#[test]
fn post_stream_reports_cancellation_after_keeping_delivered_lines() {
    let server = MockServer::new(vec![MockResponse::bytes(
        200,
        vec![b"data: one\n".to_vec(), b"data: two\n".to_vec()],
        Duration::from_millis(200),
    )]);
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    let mut lines: Vec<String> = Vec::new();
    let request = HttpRequest::post(
        server.url("/v1/chat/completions"),
        json!({"stream": true}),
        10.0,
    );

    let error = transport()
        .post_stream(
            &request,
            &mut |line| {
                lines.push(line.to_owned());
                flag.store(true, Ordering::SeqCst);
            },
            &|| cancelled.load(Ordering::SeqCst),
        )
        .expect_err("a set cancel flag must stop the stream");

    assert_eq!(error.code(), ErrorCode::LlmCancelled);
    assert_eq!(lines, vec!["data: one"]);
}

#[test]
fn post_stream_rejects_an_oversized_line() {
    let mut line = vec![b'a'; MAX_STREAM_LINE_CHARS + 1];
    line.push(b'\n');
    let server = MockServer::new(vec![MockResponse::bytes(200, vec![line], Duration::ZERO)]);
    let request = HttpRequest::post(
        server.url("/v1/chat/completions"),
        json!({"stream": true}),
        10.0,
    );

    let error = transport()
        .post_stream(&request, &mut |_line| {}, &|| false)
        .expect_err("an oversized line must fail");
    assert_eq!(error.code(), ErrorCode::ModelHttpError);
    assert!(
        error.message().contains("line is too large"),
        "unexpected line-cap message: {}",
        error.message()
    );
}

#[test]
fn post_stream_rejects_a_body_over_the_stream_byte_cap() {
    let mut chunk = Vec::with_capacity(8 * 1024);
    for _ in 0..1024 {
        chunk.extend_from_slice(b"data: x\n");
    }
    let chunks = vec![chunk; (MAX_STREAM_BYTES / (8 * 1024)) + 2];
    let server = MockServer::new(vec![MockResponse::bytes(200, chunks, Duration::ZERO)]);
    let request = HttpRequest::post(
        server.url("/v1/chat/completions"),
        json!({"stream": true}),
        10.0,
    );

    let error = transport()
        .post_stream(&request, &mut |_line| {}, &|| false)
        .expect_err("an oversized stream must fail");
    assert_eq!(error.code(), ErrorCode::ModelHttpError);
    assert!(
        error.message().contains("too large"),
        "unexpected stream-cap message: {}",
        error.message()
    );
}

#[test]
fn post_stream_surfaces_a_non_success_status_before_any_line() {
    let server = MockServer::new(vec![MockResponse::json(
        429,
        "{\"error\":\"rate limited\"}",
    )]);
    let request = HttpRequest::post(
        server.url("/v1/chat/completions"),
        json!({"stream": true}),
        10.0,
    );
    let mut lines: Vec<String> = Vec::new();

    let error = transport()
        .post_stream(&request, &mut |line| lines.push(line.to_owned()), &|| false)
        .expect_err("HTTP 429 must fail");

    assert_eq!(error.code(), ErrorCode::ModelHttpError);
    assert_eq!(
        error.details().get("status").and_then(Value::as_u64),
        Some(429)
    );
    assert!(lines.is_empty());
}

#[test]
fn transports_can_be_constructed_concurrently_and_reused() {
    let mut responses = Vec::new();
    for _ in 0..9 {
        responses.push(MockResponse::json(200, "{\"ok\":true}"));
    }
    let server = MockServer::new(responses);
    let mut handles = Vec::new();
    for _ in 0..8 {
        let url = server.url("/v1/models");
        handles.push(thread::spawn(move || {
            let transport = ReqwestTransport::new().expect("concurrent transport construction");
            transport
                .get_json(&HttpRequest::get(url, 10.0))
                .expect("concurrent GET")
        }));
    }
    for handle in handles {
        let decoded = handle.join().expect("concurrent worker");
        assert_eq!(decoded.get("ok").and_then(Value::as_bool), Some(true));
    }
    // A second sequential construction reuses the already-installed provider.
    let second = transport();
    assert_eq!(
        second
            .get_json(&HttpRequest::get(server.url("/v1/models"), 10.0))
            .expect("a later transport")
            .get("ok")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(server.requests().len(), 9);
    assert!(server
        .requests()
        .iter()
        .all(|request| request.header("user-agent") == Some(USER_AGENT)));
}
