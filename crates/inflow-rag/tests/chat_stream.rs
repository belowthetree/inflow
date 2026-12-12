//! Integration tests for OpenAI-compatible SSE and Ollama NDJSON streaming.
//!
//! Streaming lines are replayed by an in-memory [`HttpTransport`] so each test
//! controls every event and cancellation point; one loopback test proves the
//! real transport sends the exact wire request (method, path, User-Agent,
//! session header and JSON body). No test opens an external connection.

mod support;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use inflow_domain::error::{ErrorCode, IwError, Result as DomainResult};
use inflow_domain::models::JsonMap;
use inflow_rag::chat::{
    ChatConfig, OllamaChat, OpenAICompatibleChat, MAX_CHAT_REPLY_CHARS, OLLAMA_CHAT_PROVIDER_ID,
    OPENAI_COMPATIBLE_CHAT_PROVIDER_ID, OPENCODE_GO_CHAT_PROVIDER_ID, OPENCODE_SESSION_HEADER,
    OPENCODE_SESSION_PREFIX,
};
use inflow_rag::contracts::{ChatProvider, ChatReply};
use inflow_rag::http::{HttpRequest, HttpTransport, USER_AGENT};
use inflow_rag::settings::ReasoningEffort;
use serde_json::{json, Value};
use support::{MockResponse, MockServer};

const KEY_ENV: &str = "INFOWORLD_TEST_CHAT_STREAM_KEY";
const TEST_KEY: &str = "test-only-stream-secret";

// ---------------------------------------------------------------------------
// In-memory streaming transport
// ---------------------------------------------------------------------------

enum Script {
    Lines(Vec<String>),
    LinesThenFailure(Vec<String>, IwError),
    Failure(IwError),
}

struct StreamTransport {
    requests: Mutex<Vec<HttpRequest>>,
    scripts: Mutex<VecDeque<Script>>,
    check_cancel: bool,
}

impl StreamTransport {
    fn new(scripts: Vec<Script>, check_cancel: bool) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            scripts: Mutex::new(VecDeque::from(scripts)),
            check_cancel,
        }
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests
            .lock()
            .expect("request log lock")
            .iter()
            .cloned()
            .collect()
    }

    fn deliver(
        &self,
        lines: &[String],
        on_line: &mut dyn FnMut(&str),
        cancel: &dyn Fn() -> bool,
    ) -> DomainResult<()> {
        for line in lines {
            if self.check_cancel && cancel() {
                return Err(stream_cancelled_error());
            }
            on_line(line);
        }
        Ok(())
    }
}

impl HttpTransport for StreamTransport {
    fn get_json(&self, _request: &HttpRequest) -> DomainResult<JsonMap> {
        panic!("streaming chat tests never issue JSON GET requests")
    }

    fn post_json(&self, _request: &HttpRequest) -> DomainResult<JsonMap> {
        panic!("streaming chat tests never issue buffered POST requests")
    }

    fn post_stream(
        &self,
        request: &HttpRequest,
        on_line: &mut dyn FnMut(&str),
        cancel: &dyn Fn() -> bool,
    ) -> DomainResult<()> {
        self.requests
            .lock()
            .expect("request log lock")
            .push(request.clone());
        if self.check_cancel && cancel() {
            return Err(stream_cancelled_error());
        }
        let script = self
            .scripts
            .lock()
            .expect("script queue lock")
            .pop_front()
            .expect("a scripted stream");
        match script {
            Script::Failure(error) => Err(error),
            Script::Lines(lines) => self.deliver(&lines, on_line, cancel),
            Script::LinesThenFailure(lines, error) => {
                self.deliver(&lines, on_line, cancel)?;
                Err(error)
            }
        }
    }
}

fn stream_cancelled_error() -> IwError {
    IwError::new(ErrorCode::LlmCancelled, "model request cancelled")
}

fn scripted_error(message: impl Into<String>, status: Option<u64>) -> IwError {
    let mut error = IwError::new(ErrorCode::ModelHttpError, message);
    if let Some(status) = status {
        error = error.with_detail("status", status);
    }
    error
}

fn json_map(value: Value) -> JsonMap {
    match value {
        Value::Object(map) => map,
        _ => panic!("expected a JSON object"),
    }
}

fn messages() -> Vec<JsonMap> {
    vec![json_map(json!({"role": "user", "content": "hello"}))]
}

fn messages_json() -> Value {
    json!([{"role": "user", "content": "hello"}])
}

fn tool_schema() -> Value {
    json!({
        "type": "function",
        "function": {"name": "info_search", "parameters": {"type": "object"}}
    })
}

fn tools() -> Vec<JsonMap> {
    vec![json_map(tool_schema())]
}

fn sse(delta: Value) -> String {
    format!("data: {}", json!({"choices": [{"delta": delta}]}))
}

fn sse_done() -> String {
    "data: [DONE]".to_owned()
}

fn ndjson(value: Value) -> String {
    value.to_string()
}

fn openai_with(fake: &Arc<StreamTransport>, config: ChatConfig) -> OpenAICompatibleChat {
    let transport: Arc<dyn HttpTransport> = fake.clone();
    OpenAICompatibleChat::with_transport(config, transport).expect("build the OpenAI provider")
}

fn ollama_with(fake: &Arc<StreamTransport>, config: ChatConfig) -> OllamaChat {
    let transport: Arc<dyn HttpTransport> = fake.clone();
    OllamaChat::with_transport(config, transport).expect("build the Ollama provider")
}

fn openai_config(base_url: impl Into<String>, model: impl Into<String>) -> ChatConfig {
    ChatConfig::new(OPENAI_COMPATIBLE_CHAT_PROVIDER_ID, base_url, model)
}

fn detail<'a>(error: &'a IwError, key: &str) -> &'a Value {
    error
        .details()
        .get(key)
        .unwrap_or_else(|| panic!("missing error detail {key:?}"))
}

fn rendered(error: &IwError) -> String {
    format!(
        "{} {}",
        error.message(),
        Value::Object(error.details().clone())
    )
}

fn stream_reply(provider: &dyn ChatProvider, deltas: &mut Vec<String>) -> DomainResult<ChatReply> {
    let mut on_text = |text: &str| deltas.push(text.to_owned());
    provider.chat_stream(&messages(), Some(&tools()), &mut on_text, &|| false)
}

// ---------------------------------------------------------------------------
// OpenAI-compatible SSE
// ---------------------------------------------------------------------------

#[test]
fn openai_stream_sends_the_exact_request_and_forwards_text_deltas() {
    let fake = Arc::new(StreamTransport::new(
        vec![
            Script::Lines(vec![
                ": keep-alive".to_owned(),
                String::new(),
                sse(json!({"role": "assistant"})),
                sse(json!({"content": "Hello"})),
                "event: message".to_owned(),
                sse(json!({"content": " 世界"})),
                r#"data: {"choices": [], "usage": {"total_tokens": 3}}"#.to_owned(),
                sse_done(),
                sse(json!({"content": "ignored after DONE"})),
            ]),
            Script::Lines(vec![sse_done()]),
        ],
        false,
    ));
    let provider = openai_with(
        &fake,
        ChatConfig::new(OPENCODE_GO_CHAT_PROVIDER_ID, "http://127.0.0.1:9/v1", "m")
            .with_timeout_seconds(7.5),
    )
    .with_api_key("stream-key");

    let mut deltas: Vec<String> = Vec::new();
    let reply = stream_reply(&provider, &mut deltas).expect("stream text");
    assert_eq!(reply.text.as_deref(), Some("Hello 世界"));
    assert!(reply.tool_calls.is_empty());
    assert_eq!(deltas, vec!["Hello", " 世界"]);

    let mut second_deltas: Vec<String> = Vec::new();
    provider
        .chat_stream(
            &messages(),
            None,
            &mut |text| second_deltas.push(text.to_owned()),
            &|| false,
        )
        .expect("stream without tools");
    assert!(second_deltas.is_empty());

    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    let request = &requests[0];
    assert_eq!(request.url(), "http://127.0.0.1:9/v1/chat/completions");
    assert_eq!(request.timeout_seconds(), 7.5);
    assert_eq!(
        request.headers().get("Accept").map(String::as_str),
        Some("text/event-stream")
    );
    assert_eq!(
        request.headers().get("Authorization").map(String::as_str),
        Some("Bearer stream-key")
    );
    assert!(request
        .headers()
        .get(OPENCODE_SESSION_HEADER)
        .is_some_and(|session| session.starts_with(OPENCODE_SESSION_PREFIX)));
    assert_eq!(
        request.body(),
        Some(&json!({
            "model": "m",
            "messages": messages_json(),
            "temperature": 0.0,
            "max_tokens": 1024,
            "stream": true,
            "tools": [tool_schema()],
            "tool_choice": "auto"
        }))
    );
    let second_body = requests[1].body().expect("second body");
    assert!(second_body.get("tools").is_none());
    assert!(second_body.get("tool_choice").is_none());
    assert_eq!(second_body.get("stream"), Some(&Value::Bool(true)));
}

#[test]
fn streaming_requests_carry_the_reasoning_effort_only_when_it_is_not_auto() {
    let fake = Arc::new(StreamTransport::new(
        vec![
            Script::Lines(vec![sse(json!({"content": "high"})), sse_done()]),
            Script::Lines(vec![sse(json!({"content": "auto"})), sse_done()]),
            Script::Lines(vec![
                ndjson(json!({"message": {"content": "max"}, "done": false})),
                ndjson(json!({"done": true})),
            ]),
            Script::Lines(vec![
                ndjson(json!({"message": {"content": "auto"}, "done": false})),
                ndjson(json!({"done": true})),
            ]),
        ],
        false,
    ));
    let streamed = openai_with(
        &fake,
        openai_config("http://127.0.0.1:9/v1", "m").with_reasoning_effort(ReasoningEffort::High),
    );
    let mut deltas: Vec<String> = Vec::new();
    stream_reply(&streamed, &mut deltas).expect("stream with an effort level");
    assert_eq!(deltas, vec!["high"]);

    let automatic = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let mut deltas: Vec<String> = Vec::new();
    stream_reply(&automatic, &mut deltas).expect("stream in auto");

    let with_effort = ollama_with(
        &fake,
        ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, "http://127.0.0.1:9/v1", "m")
            .with_reasoning_effort(ReasoningEffort::Max),
    );
    let mut deltas: Vec<String> = Vec::new();
    stream_reply(&with_effort, &mut deltas).expect("Ollama stream with an effort level");

    let auto_ollama = ollama_with(
        &fake,
        ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, "http://127.0.0.1:9/v1", "m"),
    );
    let mut deltas: Vec<String> = Vec::new();
    stream_reply(&auto_ollama, &mut deltas).expect("Ollama stream in auto");

    let requests = fake.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(
        requests[0].body().expect("body")["reasoning_effort"],
        json!("high")
    );
    assert_eq!(requests[0].body().expect("body")["stream"], json!(true));
    assert!(
        requests[1]
            .body()
            .expect("body")
            .get("reasoning_effort")
            .is_none(),
        "auto must not send reasoning_effort"
    );
    assert_eq!(requests[2].body().expect("body")["think"], json!("max"));
    assert!(
        requests[3].body().expect("body").get("think").is_none(),
        "auto must not send think"
    );
}

#[test]
fn openai_stream_loopback_reports_the_fixed_user_agent_and_session() {
    let body = format!("{}\n\ndata: [DONE]\n", sse(json!({"content": "streamed"})));
    let split = body.find("am").expect("the split marker") + 1;
    let server = MockServer::new(vec![MockResponse::bytes(
        200,
        vec![
            body.as_bytes()[..split].to_vec(),
            body.as_bytes()[split..].to_vec(),
        ],
        Duration::ZERO,
    )]);
    let provider = OpenAICompatibleChat::new(ChatConfig::new(
        OPENCODE_GO_CHAT_PROVIDER_ID,
        server.url("/v1"),
        "test-model",
    ))
    .expect("build the loopback provider")
    .with_api_key("sk-test");

    let mut deltas: Vec<String> = Vec::new();
    let reply = provider
        .chat_stream(
            &messages(),
            None,
            &mut |text| deltas.push(text.to_owned()),
            &|| false,
        )
        .expect("loopback stream");
    assert_eq!(reply.text.as_deref(), Some("streamed"));
    assert_eq!(deltas, vec!["streamed"]);

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method(), "POST");
    assert_eq!(requests[0].path(), "/v1/chat/completions");
    assert_eq!(requests[0].header("user-agent"), Some(USER_AGENT));
    assert!(requests[0]
        .header(OPENCODE_SESSION_HEADER)
        .is_some_and(|session| session.starts_with(OPENCODE_SESSION_PREFIX)));
    assert!(requests[0].has_body());
    let recorded = requests[0].body_json();
    assert_eq!(recorded.get("stream"), Some(&Value::Bool(true)));
    assert_eq!(
        recorded.get("model").and_then(Value::as_str),
        Some("test-model")
    );
}

#[test]
fn openai_stream_accumulates_tool_call_fragments_by_index() {
    let fake = Arc::new(StreamTransport::new(
        vec![Script::Lines(vec![
            sse(json!({"tool_calls": [{
                "index": 0,
                "id": "call-a",
                "function": {"name": "info_search", "arguments": "{\"query\""}
            }]})),
            sse(json!({"tool_calls": [{
                "index": 0,
                "function": {"arguments": ": \"budget\"}"}
            }]})),
            sse(json!({"tool_calls": [{
                "index": 1,
                "id": "call-b",
                "function": {"name": "info_get", "arguments": "{\"item_id\": \"i-1\"}"}
            }]})),
            sse_done(),
        ])],
        false,
    ));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));

    let mut deltas: Vec<String> = Vec::new();
    let reply = stream_reply(&provider, &mut deltas).expect("stream tool calls");

    assert_eq!(reply.text, None);
    assert!(deltas.is_empty());
    assert_eq!(
        reply
            .tool_calls
            .iter()
            .map(|call| (call.id.as_str(), call.name.as_str()))
            .collect::<Vec<_>>(),
        vec![("call-a", "info_search"), ("call-b", "info_get")]
    );
    assert_eq!(
        reply.tool_calls[0].arguments,
        json_map(json!({"query": "budget"}))
    );
    assert_eq!(
        reply.tool_calls[1].arguments,
        json_map(json!({"item_id": "i-1"}))
    );
}

#[test]
fn openai_stream_rejects_malformed_events() {
    let cases = [
        (
            "invalid JSON",
            vec!["data: {not json".to_owned()],
            "invalid JSON stream",
        ),
        (
            "unexpected data",
            vec!["data: 5".to_owned()],
            "unexpected stream data",
        ),
        (
            "non-text content",
            vec![sse(json!({"content": 5}))],
            "non-text content",
        ),
        (
            "tool calls not an array",
            vec![sse(json!({"tool_calls": {"oops": 1}}))],
            "malformed tool calls",
        ),
        (
            "tool call not an object",
            vec![sse(json!({"tool_calls": ["bad"]}))],
            "malformed tool call",
        ),
        (
            "negative index",
            vec![sse(json!({"tool_calls": [{
                "index": -1,
                "function": {"name": "info_search", "arguments": "{}"}
            }]}))],
            "malformed tool call",
        ),
        (
            "too many calls",
            vec![sse(json!({"tool_calls": [{
                "index": 16,
                "id": "call-a",
                "function": {"name": "info_search", "arguments": "{}"}
            }]}))],
            "too many tool calls",
        ),
        (
            "missing id",
            vec![sse(json!({"tool_calls": [{
                "index": 0,
                "function": {"name": "info_search", "arguments": "{}"}
            }]}))],
            "tool call has no id",
        ),
        (
            "missing name",
            vec![sse(json!({"tool_calls": [{
                "index": 0,
                "id": "call-a",
                "function": {"arguments": "{}"}
            }]}))],
            "tool call has no name",
        ),
        (
            "bad tool arguments",
            vec![sse(json!({"tool_calls": [{
                "index": 0,
                "id": "call-a",
                "function": {"name": "info_search", "arguments": "{\"query\":"}
            }]}))],
            "invalid tool arguments",
        ),
        (
            "array arguments",
            vec![sse(json!({"tool_calls": [{
                "index": 0,
                "id": "call-a",
                "function": {"name": "info_search", "arguments": ["bad"]}
            }]}))],
            "tool arguments must be an object",
        ),
    ];
    for (label, lines, expected) in cases {
        let fake = Arc::new(StreamTransport::new(vec![Script::Lines(lines)], false));
        let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
        let error = provider
            .chat_stream(&messages(), None, &mut |_text| {}, &|| false)
            .expect_err("a malformed stream must fail");
        assert_eq!(error.code(), ErrorCode::LlmProviderError, "{label}");
        assert!(
            error.message().contains(expected),
            "{label}: expected {expected:?} in {}",
            error.message()
        );
    }
}

#[test]
fn openai_stream_checks_cancel_before_the_request() {
    let fake = Arc::new(StreamTransport::new(
        vec![Script::Lines(vec![sse_done()])],
        false,
    ));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let mut deltas: Vec<String> = Vec::new();

    let error = provider
        .chat_stream(
            &messages(),
            None,
            &mut |text| deltas.push(text.to_owned()),
            &|| true,
        )
        .expect_err("a pre-set cancel flag must fail");

    assert_eq!(error.code(), ErrorCode::LlmCancelled);
    assert!(deltas.is_empty());
    assert!(
        fake.requests().is_empty(),
        "cancellation before opening must not send a request"
    );
}

#[test]
fn openai_stream_cancel_mid_stream_keeps_the_delivered_text() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    let fake = Arc::new(StreamTransport::new(
        vec![Script::Lines(vec![
            sse(json!({"content": "partial"})),
            sse(json!({"content": "more"})),
            sse_done(),
        ])],
        false,
    ));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let mut deltas: Vec<String> = Vec::new();

    let error = provider
        .chat_stream(
            &messages(),
            None,
            &mut |text| {
                deltas.push(text.to_owned());
                flag.store(true, Ordering::SeqCst);
            },
            &|| cancelled.load(Ordering::SeqCst),
        )
        .expect_err("cancelling inside on_text must stop the stream");

    assert_eq!(error.code(), ErrorCode::LlmCancelled);
    assert_eq!(deltas, vec!["partial"]);
    let collected = deltas.concat();
    assert_eq!(collected, "partial");
}

#[test]
fn openai_stream_transport_cancellation_is_llm_cancelled() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    let fake = Arc::new(StreamTransport::new(
        vec![Script::Lines(vec![
            sse(json!({"content": "part"})),
            sse(json!({"content": "rest"})),
        ])],
        true,
    ));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let mut deltas: Vec<String> = Vec::new();

    let error = provider
        .chat_stream(
            &messages(),
            None,
            &mut |text| {
                deltas.push(text.to_owned());
                flag.store(true, Ordering::SeqCst);
            },
            &|| cancelled.load(Ordering::SeqCst),
        )
        .expect_err("transport-level cancellation must surface");

    assert_eq!(error.code(), ErrorCode::LlmCancelled);
    assert_eq!(deltas, vec!["part"]);
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn openai_stream_transport_error_after_partial_text_is_scrubbed() {
    let fake = Arc::new(StreamTransport::new(
        vec![Script::LinesThenFailure(
            vec![sse(json!({"content": "partial"}))],
            scripted_error(
                format!("model endpoint returned HTTP 429: invalid {TEST_KEY} at C:\\Users\\Alice\\private.db"),
                Some(429),
            ),
        )],
        false,
    ));
    let provider =
        openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m")).with_api_key(TEST_KEY);
    let mut deltas: Vec<String> = Vec::new();

    let error = provider
        .chat_stream(
            &messages(),
            None,
            &mut |text| deltas.push(text.to_owned()),
            &|| false,
        )
        .expect_err("a stream failure must surface");

    assert_eq!(error.code(), ErrorCode::LlmProviderError);
    assert_eq!(detail(&error, "status"), &json!(429));
    let rendered = rendered(&error);
    for secret in [TEST_KEY, "Alice", "private.db"] {
        assert!(
            !rendered.contains(secret),
            "the stream error must not echo {secret:?}: {rendered}"
        );
    }
    assert_eq!(deltas.concat(), "partial");
}

#[test]
fn openai_stream_truncates_the_reply_at_the_character_cap() {
    let long = "x".repeat(MAX_CHAT_REPLY_CHARS + 25);
    let fake = Arc::new(StreamTransport::new(
        vec![Script::Lines(vec![
            sse(json!({ "content": long })),
            sse_done(),
        ])],
        false,
    ));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let mut deltas: Vec<String> = Vec::new();

    let reply = stream_reply(&provider, &mut deltas).expect("a long stream is bounded");

    assert_eq!(
        reply.text.as_deref().map(str::len),
        Some(MAX_CHAT_REPLY_CHARS)
    );
    assert_eq!(deltas.concat().len(), MAX_CHAT_REPLY_CHARS);
}

#[test]
fn openai_stream_distinguishes_empty_and_whitespace_text() {
    let fake = Arc::new(StreamTransport::new(
        vec![
            Script::Lines(vec![
                sse(json!({"role": "assistant"})),
                sse(json!({"content": ""})),
                sse_done(),
            ]),
            Script::Lines(vec![sse(json!({"content": "   "})), sse_done()]),
        ],
        false,
    ));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let mut empty_deltas: Vec<String> = Vec::new();
    let empty = stream_reply(&provider, &mut empty_deltas).expect("empty stream");
    assert_eq!(empty.text, None);
    assert!(empty_deltas.is_empty());

    let mut blank_deltas: Vec<String> = Vec::new();
    let blank = stream_reply(&provider, &mut blank_deltas).expect("blank stream");
    assert_eq!(blank.text.as_deref(), Some(""));
    assert_eq!(blank_deltas, vec!["   "]);
}

#[test]
fn openai_stream_unavailable_provider_does_not_send_a_request() {
    let fake = Arc::new(StreamTransport::new(Vec::new(), false));
    let provider = openai_with(
        &fake,
        openai_config("http://127.0.0.1:9/v1", "").with_api_key_env(KEY_ENV),
    );
    let error = provider
        .chat_stream(&messages(), None, &mut |_text| {}, &|| false)
        .expect_err("an unconfigured provider must fail");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    assert!(fake.requests().is_empty());
}

// ---------------------------------------------------------------------------
// Ollama NDJSON
// ---------------------------------------------------------------------------

#[test]
fn ollama_stream_sends_the_exact_request_and_forwards_ndjson_text() {
    let fake = Arc::new(StreamTransport::new(
        vec![Script::Lines(vec![
            ndjson(json!({"message": {"content": "预算"}, "done": false})),
            String::new(),
            ndjson(json!({"message": {"content": "是 1000"}, "done": false})),
            ndjson(json!({"done": true})),
            ndjson(json!({"message": {"content": "ignored"}, "done": true})),
        ])],
        false,
    ));
    let provider = ollama_with(
        &fake,
        ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, "", "qwen2.5").with_timeout_seconds(4.0),
    )
    .with_api_key("ollama-key");
    let mut deltas: Vec<String> = Vec::new();

    let reply = stream_reply(&provider, &mut deltas).expect("Ollama NDJSON stream");

    assert_eq!(reply.text.as_deref(), Some("预算是 1000"));
    assert_eq!(deltas, vec!["预算", "是 1000"]);
    let requests = fake.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url(), "http://127.0.0.1:11434/api/chat");
    assert_eq!(requests[0].timeout_seconds(), 4.0);
    assert_eq!(
        requests[0]
            .headers()
            .get("Authorization")
            .map(String::as_str),
        Some("Bearer ollama-key")
    );
    assert_eq!(
        requests[0].body(),
        Some(&json!({
            "model": "qwen2.5",
            "messages": messages_json(),
            "stream": true,
            "options": {"temperature": 0.0, "num_predict": 1024},
            "tools": [tool_schema()]
        }))
    );
}

#[test]
fn ollama_stream_accumulates_tool_calls_and_rejects_malformed_events() {
    let tool_line = ndjson(json!({
        "message": {
            "content": "",
            "tool_calls": [{
                "function": {"name": "info_search", "arguments": {"query": "预算"}}
            }]
        },
        "done": true
    }));
    let fake = Arc::new(StreamTransport::new(
        vec![Script::Lines(vec![tool_line])],
        false,
    ));
    let provider = ollama_with(&fake, ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, "", "m"));
    let mut deltas: Vec<String> = Vec::new();
    let reply = stream_reply(&provider, &mut deltas).expect("Ollama tool calls");
    assert_eq!(reply.text, None);
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].id, "call_0");
    assert_eq!(reply.tool_calls[0].name, "info_search");
    assert_eq!(
        reply.tool_calls[0].arguments,
        json_map(json!({"query": "预算"}))
    );

    let cases = [
        (
            "invalid JSON",
            vec!["{not json".to_owned()],
            "invalid JSON stream",
        ),
        (
            "unexpected data",
            vec!["5".to_owned()],
            "unexpected stream data",
        ),
        (
            "non-text content",
            vec![ndjson(json!({"message": {"content": 5}}))],
            "non-text content",
        ),
        (
            "missing name",
            vec![ndjson(json!({
                "message": {"tool_calls": [{"function": {"arguments": {}}}]}
            }))],
            "tool call has no name",
        ),
        (
            "bad tool arguments",
            vec![ndjson(json!({
                "message": {"tool_calls": [{
                    "function": {"name": "info_search", "arguments": "{"}
                }]}
            }))],
            "invalid tool arguments",
        ),
    ];
    for (label, lines, expected) in cases {
        let fake = Arc::new(StreamTransport::new(vec![Script::Lines(lines)], false));
        let provider = ollama_with(&fake, ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, "", "m"));
        let error = provider
            .chat_stream(&messages(), None, &mut |_text| {}, &|| false)
            .expect_err("a malformed Ollama stream must fail");
        assert_eq!(error.code(), ErrorCode::LlmProviderError, "{label}");
        assert!(
            error.message().contains(expected),
            "{label}: expected {expected:?} in {}",
            error.message()
        );
        assert!(error.details().get("status").is_none(), "{label}");
    }

    let error_line = ndjson(json!({"error": format!("model missing with key {TEST_KEY}")}));
    let fake = Arc::new(StreamTransport::new(
        vec![Script::Lines(vec![error_line])],
        false,
    ));
    let provider = ollama_with(&fake, ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, "", "m"))
        .with_api_key(TEST_KEY);
    let error = provider
        .chat_stream(&messages(), None, &mut |_text| {}, &|| false)
        .expect_err("an Ollama stream error must surface");
    assert!(
        error.message().contains("model missing"),
        "{}",
        error.message()
    );
    assert!(
        error.message().contains("[redacted]"),
        "{}",
        error.message()
    );
    assert!(!rendered(&error).contains(TEST_KEY));
}

#[test]
fn ollama_stream_cancel_mid_stream_keeps_the_delivered_text() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    let fake = Arc::new(StreamTransport::new(
        vec![Script::Lines(vec![
            ndjson(json!({"message": {"content": "part"}, "done": false})),
            ndjson(json!({"message": {"content": "rest"}, "done": false})),
        ])],
        false,
    ));
    let provider = ollama_with(&fake, ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, "", "m"));
    let mut deltas: Vec<String> = Vec::new();

    let error = provider
        .chat_stream(
            &messages(),
            None,
            &mut |text| {
                deltas.push(text.to_owned());
                flag.store(true, Ordering::SeqCst);
            },
            &|| cancelled.load(Ordering::SeqCst),
        )
        .expect_err("cancelling inside on_text must stop the NDJSON stream");

    assert_eq!(error.code(), ErrorCode::LlmCancelled);
    assert_eq!(deltas, vec!["part"]);
}

#[test]
fn ollama_stream_uses_the_local_default_endpoint_and_reports_timeouts() {
    let fake = Arc::new(StreamTransport::new(
        vec![Script::Lines(vec![ndjson(json!({"done": true}))])],
        false,
    ));
    let provider = ollama_with(&fake, ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, "", "m"));
    provider
        .chat_stream(&messages(), None, &mut |_text| {}, &|| false)
        .expect("a finished stream");
    assert_eq!(fake.requests()[0].url(), "http://127.0.0.1:11434/api/chat");

    let server = MockServer::new(vec![
        MockResponse::json(200, "{}").with_header_delay(Duration::from_millis(500))
    ]);
    let provider = OllamaChat::new(
        ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, server.url(""), "m").with_timeout_seconds(0.05),
    )
    .expect("build the loopback provider");
    let error = provider
        .chat_stream(&messages(), None, &mut |_text| {}, &|| false)
        .expect_err("a delayed stream must time out");
    assert_eq!(error.code(), ErrorCode::LlmProviderError);
    assert!(error.message().contains("timed out"), "{}", error.message());
}

// ---------------------------------------------------------------------------
// Non-streaming providers keep the trait fallback
// ---------------------------------------------------------------------------

struct PlainChat {
    calls: AtomicUsize,
}

impl ChatProvider for PlainChat {
    fn provider_id(&self) -> &str {
        "plain"
    }

    fn model(&self) -> &str {
        "plain-model"
    }

    fn supports_tools(&self) -> bool {
        false
    }

    fn available(&self) -> bool {
        true
    }

    fn chat(&self, _messages: &[JsonMap], _tools: Option<&[JsonMap]>) -> DomainResult<ChatReply> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ChatReply {
            text: Some("Whole answer".to_owned()),
            tool_calls: Vec::new(),
        })
    }
}

#[test]
fn non_streaming_providers_keep_the_cancellable_fallback() {
    let provider = PlainChat {
        calls: AtomicUsize::new(0),
    };
    let mut cancelled_deltas: Vec<String> = Vec::new();
    let error = provider
        .chat_stream(
            &messages(),
            None,
            &mut |text| cancelled_deltas.push(text.to_owned()),
            &|| true,
        )
        .expect_err("the fallback must check cancellation first");
    assert_eq!(error.code(), ErrorCode::LlmCancelled);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    assert!(cancelled_deltas.is_empty());

    let mut deltas: Vec<String> = Vec::new();
    let reply = {
        let mut on_text = |text: &str| deltas.push(text.to_owned());
        provider
            .chat_stream(&messages(), None, &mut on_text, &|| false)
            .expect("the fallback delivers the final text once")
    };
    assert_eq!(reply.text.as_deref(), Some("Whole answer"));
    assert_eq!(deltas, vec!["Whole answer"]);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider.provider_id(), "plain");
    assert!(!provider.supports_tools());
    assert_eq!(provider.model(), "plain-model");
    assert!(provider.available());
}

// The environment variable is the second supported credential source, so a
// stream failure must redact it exactly like a runtime key.
#[test]
fn environment_key_is_redacted_in_stream_errors() {
    let _env = inflow_testkit::EnvVarGuard::set(KEY_ENV, TEST_KEY);
    let fake = Arc::new(StreamTransport::new(
        vec![Script::Failure(scripted_error(
            format!("model endpoint returned HTTP 500: key {TEST_KEY}"),
            Some(500),
        ))],
        false,
    ));
    let provider = openai_with(
        &fake,
        openai_config("http://127.0.0.1:9/v1", "m").with_api_key_env(KEY_ENV),
    );
    let error = provider
        .chat_stream(&messages(), None, &mut |_text| {}, &|| false)
        .expect_err("the transport error must surface");
    assert_eq!(detail(&error, "status"), &json!(500));
    assert!(
        error.message().contains("[redacted]"),
        "{}",
        error.message()
    );
    assert!(!rendered(&error).contains(TEST_KEY));
}
