//! Integration tests for the buffered chat adapters, model discovery and
//! connection probes.
//!
//! Exact requests are asserted against a scripted loopback server (method,
//! path, headers, User-Agent, body). Response/error branches that need precise
//! control use an in-memory [`HttpTransport`]. No test opens an external
//! connection, reads a database or writes a real user data directory.

mod support;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use inflow_domain::error::{ErrorCode, IwError, Result as DomainResult};
use inflow_domain::models::JsonMap;
use inflow_rag::chat::{
    build_chat_provider_with_transport, discover_models, discover_models_with_transport,
    probe_chat, probe_chat_with_transport, ChatConfig, ChatProbe, OllamaChat, OpenAICompatibleChat,
    MAX_CHAT_REPLY_CHARS, MAX_CHAT_TOOL_CALLS, MAX_PROBE_REPLY_CHARS, OLLAMA_CHAT_PROVIDER_ID,
    OPENAI_COMPATIBLE_CHAT_PROVIDER_ID, OPENCODE_GO_CHAT_PROVIDER_ID, OPENCODE_SESSION_HEADER,
    OPENCODE_SESSION_PREFIX, PROBE_MESSAGE,
};
use inflow_rag::contracts::ChatProvider;
use inflow_rag::http::{
    HttpRequest, HttpTransport, CONNECTION_PROBE_TIMEOUT_SECONDS, MODEL_DISCOVERY_TIMEOUT_SECONDS,
    USER_AGENT,
};
use inflow_rag::settings::{LlmSettings, ProviderKind, ReasoningEffort};
use inflow_testkit::{EnvVarGuard, TempDataDir};
use serde_json::{json, Value};
use support::{MockResponse, MockServer};

const KEY_ENV: &str = "INFOWORLD_TEST_CHAT_API_KEY";
const TEST_KEY: &str = "test-only-chat-secret";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

struct FakeTransport {
    requests: Mutex<Vec<HttpRequest>>,
    responses: Mutex<VecDeque<Result<JsonMap, IwError>>>,
}

impl FakeTransport {
    fn new(responses: Vec<Result<JsonMap, IwError>>) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            responses: Mutex::new(VecDeque::from(responses)),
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

    fn record(&self, request: &HttpRequest) {
        self.requests
            .lock()
            .expect("request log lock")
            .push(request.clone());
    }

    fn next(&self) -> DomainResult<JsonMap> {
        self.responses
            .lock()
            .expect("response queue lock")
            .pop_front()
            .expect("a scripted chat response")
    }
}

impl HttpTransport for FakeTransport {
    fn get_json(&self, request: &HttpRequest) -> DomainResult<JsonMap> {
        self.record(request);
        self.next()
    }

    fn post_json(&self, request: &HttpRequest) -> DomainResult<JsonMap> {
        self.record(request);
        self.next()
    }

    fn post_stream(
        &self,
        _request: &HttpRequest,
        _on_line: &mut dyn FnMut(&str),
        _cancel: &dyn Fn() -> bool,
    ) -> DomainResult<()> {
        panic!("buffered chat tests never stream responses")
    }
}

fn json_map(value: Value) -> JsonMap {
    match value {
        Value::Object(map) => map,
        _ => panic!("expected a JSON object"),
    }
}

fn ok(value: Value) -> Result<JsonMap, IwError> {
    Ok(json_map(value))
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
        "function": {
            "name": "info_search",
            "parameters": {"type": "object", "properties": {}}
        }
    })
}

fn tools() -> Vec<JsonMap> {
    vec![json_map(tool_schema())]
}

fn choice(content: Value) -> Value {
    json!({"choices": [{"message": {"content": content}}]})
}

fn tool_calls_reply(calls: Value) -> Value {
    json!({"choices": [{"message": {"content": null, "tool_calls": calls}}]})
}

fn llm_error(message: impl Into<String>, status: Option<u64>) -> IwError {
    let mut error = IwError::new(ErrorCode::ModelHttpError, message);
    if let Some(status) = status {
        error = error.with_detail("status", status);
    }
    error
}

fn rendered(error: &IwError) -> String {
    format!(
        "{} {}",
        error.message(),
        Value::Object(error.details().clone())
    )
}

fn detail<'a>(error: &'a IwError, key: &str) -> &'a Value {
    error
        .details()
        .get(key)
        .unwrap_or_else(|| panic!("missing error detail {key:?}"))
}

fn openai_config(base_url: impl Into<String>, model: impl Into<String>) -> ChatConfig {
    ChatConfig::new(OPENAI_COMPATIBLE_CHAT_PROVIDER_ID, base_url, model)
}

fn openai_with(fake: &Arc<FakeTransport>, config: ChatConfig) -> OpenAICompatibleChat {
    let transport: Arc<dyn HttpTransport> = fake.clone();
    OpenAICompatibleChat::with_transport(config, transport).expect("build the OpenAI provider")
}

fn ollama_with(fake: &Arc<FakeTransport>, config: ChatConfig) -> OllamaChat {
    let transport: Arc<dyn HttpTransport> = fake.clone();
    OllamaChat::with_transport(config, transport).expect("build the Ollama provider")
}

// ---------------------------------------------------------------------------
// OpenAI-compatible buffered chat
// ---------------------------------------------------------------------------

#[test]
fn openai_chat_sends_the_exact_request_and_keeps_a_stable_session() {
    let server = MockServer::new(vec![
        MockResponse::json(200, choice(json!("pong")).to_string()),
        MockResponse::json(200, choice(json!("pong")).to_string()),
    ]);
    let provider = OpenAICompatibleChat::new(
        ChatConfig::new(
            OPENCODE_GO_CHAT_PROVIDER_ID,
            server.url("/v1"),
            "test-model",
        )
        .with_timeout_seconds(5.0),
    )
    .expect("build the loopback provider")
    .with_api_key("sk-test");

    let first = provider.chat(&messages(), None).expect("first chat");
    assert_eq!(first.text.as_deref(), Some("pong"));
    assert!(first.tool_calls.is_empty());
    let second = provider.chat(&messages(), None).expect("second chat");
    assert_eq!(second.text.as_deref(), Some("pong"));
    assert_eq!(provider.provider_id(), OPENCODE_GO_CHAT_PROVIDER_ID);
    assert_eq!(provider.model(), "test-model");
    assert!(provider.supports_tools());
    assert!(provider.available());

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let request = &requests[0];
    assert_eq!(request.method(), "POST");
    assert_eq!(request.path(), "/v1/chat/completions");
    assert_eq!(request.header("user-agent"), Some(USER_AGENT));
    assert!(
        request
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/json")),
        "the request must announce JSON"
    );
    assert_eq!(request.header("authorization"), Some("Bearer sk-test"));
    let session = request
        .header(OPENCODE_SESSION_HEADER)
        .expect("the OpenCode session header");
    assert!(session.starts_with(OPENCODE_SESSION_PREFIX));
    assert_eq!(session.len(), OPENCODE_SESSION_PREFIX.len() + 32);
    assert_eq!(
        request.header(OPENCODE_SESSION_HEADER),
        requests[1].header(OPENCODE_SESSION_HEADER),
        "one provider instance keeps one session id"
    );
    assert!(request.has_body());
    assert_eq!(
        request.body_json(),
        json!({
            "model": "test-model",
            "messages": messages_json(),
            "temperature": 0.0,
            "max_tokens": 1024
        })
    );
    let body = request.body_json();
    let object = body.as_object().expect("a JSON object");
    assert_eq!(object.len(), 4, "unexpected extra fields: {body}");
}

#[test]
fn openai_chat_sends_tools_only_when_supplied() {
    let fake = Arc::new(FakeTransport::new(vec![
        ok(choice(json!("one"))),
        ok(choice(json!("two"))),
        ok(choice(json!("three"))),
        ok(choice(json!("four"))),
    ]));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let tool_list = tools();

    provider
        .chat(&messages(), Some(&tool_list))
        .expect("chat with tools");
    provider
        .chat(&messages(), None)
        .expect("chat without tools");
    provider
        .chat(&messages(), Some(&[]))
        .expect("chat with an empty tool list");
    let required_tool = json_map(tool_schema());
    provider
        .chat_with_required_tool(&messages(), &required_tool)
        .expect("chat with a required tool");

    let requests = fake.requests();
    assert_eq!(requests.len(), 4);
    let with_tools = requests[0].body().expect("body");
    assert_eq!(with_tools.get("tools"), Some(&json!([tool_schema()])));
    assert_eq!(
        with_tools.get("tool_choice").and_then(Value::as_str),
        Some("auto")
    );
    for request in &requests[1..3] {
        let body = request.body().expect("body");
        assert!(body.get("tools").is_none(), "{body}");
        assert!(body.get("tool_choice").is_none(), "{body}");
    }
    let required = requests[3].body().expect("required tool body");
    assert_eq!(required["tools"], json!([tool_schema()]));
    assert_eq!(required["max_tokens"], 4096);
    assert_eq!(
        required["tool_choice"],
        json!({"type": "function", "function": {"name": "info_search"}})
    );
    let malformed = provider
        .chat_with_required_tool(&messages(), &serde_json::Map::new())
        .expect_err("a required tool must have a function name");
    assert_eq!(malformed.code(), inflow_domain::ErrorCode::LlmProviderError);
    assert!(
        requests.iter().all(|request| request.headers().is_empty()),
        "without a runtime key or api_key_env no Authorization header is sent"
    );
}

#[test]
fn openai_required_tool_keeps_a_larger_configured_budget() {
    let fake = Arc::new(FakeTransport::new(vec![ok(choice(json!("done")))]));
    let config = openai_config("http://127.0.0.1:9/v1", "m").with_max_tokens(5000);
    let provider = openai_with(&fake, config);
    provider
        .chat_with_required_tool(&messages(), &json_map(tool_schema()))
        .expect("required tool call");
    let requests = fake.requests();
    assert_eq!(
        requests[0].body().expect("request body")["max_tokens"],
        5000
    );
}

#[test]
fn openai_reply_text_distinguishes_missing_null_empty_and_trimmed_text() {
    let cases = [
        (json!({"choices": [{"message": {}}]}), None),
        (choice(Value::Null), None),
        (choice(json!("")), Some("")),
        (choice(json!("   ")), Some("")),
        (choice(json!(" pong ")), Some("pong")),
    ];
    for (response, expected) in cases {
        let fake = Arc::new(FakeTransport::new(vec![ok(response.clone())]));
        let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
        let reply = provider
            .chat(&messages(), None)
            .unwrap_or_else(|error| panic!("{response} must parse: {error}"));
        assert_eq!(reply.text.as_deref(), expected, "{response}");
        assert!(reply.tool_calls.is_empty());
    }
}

#[test]
fn openai_rejects_malformed_reply_shapes_and_non_text_content() {
    for response in [
        json!({}),
        json!({"choices": []}),
        json!({"choices": {}}),
        json!({"choices": ["bad"]}),
        json!({"choices": [{"message": "bad"}]}),
    ] {
        let fake = Arc::new(FakeTransport::new(vec![ok(response.clone())]));
        let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
        let error = provider
            .chat(&messages(), None)
            .expect_err("a malformed reply must fail");
        assert_eq!(error.code(), ErrorCode::LlmProviderError, "{response}");
        assert_eq!(detail(&error, "reason"), &json!("invalid_response"));
        assert_eq!(
            detail(&error, "provider"),
            &json!(OPENAI_COMPATIBLE_CHAT_PROVIDER_ID)
        );
    }

    for content in [json!(5), json!(true), json!({"a": 1}), json!([1, 2])] {
        let fake = Arc::new(FakeTransport::new(vec![ok(choice(content.clone()))]));
        let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
        let error = provider
            .chat(&messages(), None)
            .expect_err("non-text content must not be stringified");
        assert_eq!(error.code(), ErrorCode::LlmProviderError);
        assert_eq!(detail(&error, "reason"), &json!("invalid_response"));
        assert!(
            error.message().contains("non-text content"),
            "{}",
            error.message()
        );
    }

    let long = "x".repeat(MAX_CHAT_REPLY_CHARS + 10);
    let fake = Arc::new(FakeTransport::new(vec![ok(choice(json!(long)))]));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let reply = provider.chat(&messages(), None).expect("a long reply");
    assert_eq!(
        reply.text.as_deref().map(str::len),
        Some(MAX_CHAT_REPLY_CHARS)
    );
}

#[test]
fn openai_parses_complete_tool_calls() {
    let fake = Arc::new(FakeTransport::new(vec![ok(tool_calls_reply(json!([
        {
            "id": "call-a",
            "function": {"name": "info_search", "arguments": "{\"query\":\"budget\"}"}
        },
        {
            "id": "call-b",
            "function": {"name": "info_get", "arguments": {"item_id": "i-1"}}
        },
        {
            "id": "call-c",
            "function": {"name": "info_list", "arguments": ""}
        }
    ])))]));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));

    let reply = provider.chat(&messages(), None).expect("tool-call reply");

    assert_eq!(reply.text, None);
    assert_eq!(
        reply
            .tool_calls
            .iter()
            .map(|call| (call.id.as_str(), call.name.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("call-a", "info_search"),
            ("call-b", "info_get"),
            ("call-c", "info_list"),
        ]
    );
    assert_eq!(
        reply.tool_calls[0].arguments,
        json_map(json!({"query": "budget"}))
    );
    assert_eq!(
        reply.tool_calls[1].arguments,
        json_map(json!({"item_id": "i-1"}))
    );
    assert!(reply.tool_calls[2].arguments.is_empty());
}

#[test]
fn openai_rejects_bad_tool_call_payloads() {
    let cases = [
        ("not an array", json!({"oops": 1}), "malformed tool calls"),
        ("entry not an object", json!(["bad"]), "malformed tool call"),
        (
            "missing function",
            json!([{"id": "call-a"}]),
            "malformed tool call",
        ),
        (
            "missing name",
            json!([{"id": "call-a", "function": {"arguments": "{}"}}]),
            "tool call has no name",
        ),
        (
            "non-text name",
            json!([{"id": "call-a", "function": {"name": 5, "arguments": "{}"}}]),
            "tool call has no name",
        ),
        (
            "missing id",
            json!([{"function": {"name": "info_search", "arguments": "{}"}}]),
            "tool call has no id",
        ),
        (
            "empty id",
            json!([{"id": "  ", "function": {"name": "info_search", "arguments": "{}"}}]),
            "tool call has no id",
        ),
        (
            "bad argument JSON",
            json!([{
                "id": "call-a",
                "function": {"name": "info_search", "arguments": "{\"query\":"}
            }]),
            "invalid tool arguments",
        ),
        (
            "array arguments",
            json!([{
                "id": "call-a",
                "function": {"name": "info_search", "arguments": "[1, 2]"}
            }]),
            "tool arguments must be an object",
        ),
        (
            "numeric arguments",
            json!([{
                "id": "call-a",
                "function": {"name": "info_search", "arguments": 5}
            }]),
            "tool arguments must be an object",
        ),
        (
            "boolean arguments",
            json!([{
                "id": "call-a",
                "function": {"name": "info_search", "arguments": true}
            }]),
            "tool arguments must be an object",
        ),
    ];
    for (label, calls, expected) in cases {
        let fake = Arc::new(FakeTransport::new(vec![ok(tool_calls_reply(calls))]));
        let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
        let error = provider
            .chat(&messages(), None)
            .expect_err("a malformed tool call must fail");
        assert_eq!(error.code(), ErrorCode::LlmProviderError, "{label}");
        assert!(
            error.message().contains(expected),
            "{label}: expected {expected:?} in {}",
            error.message()
        );
    }

    let sixteen: Vec<Value> = (0..MAX_CHAT_TOOL_CALLS)
        .map(|index| {
            json!({
                "id": format!("call-{index}"),
                "function": {"name": "info_search", "arguments": "{}"}
            })
        })
        .collect();
    let fake = Arc::new(FakeTransport::new(vec![ok(tool_calls_reply(json!(
        sixteen
    )))]));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let reply = provider
        .chat(&messages(), None)
        .expect("16 calls are allowed");
    assert_eq!(reply.tool_calls.len(), MAX_CHAT_TOOL_CALLS);

    let seventeen: Vec<Value> = (0..MAX_CHAT_TOOL_CALLS + 1)
        .map(|index| {
            json!({
                "id": format!("call-{index}"),
                "function": {"name": "info_search", "arguments": "{}"}
            })
        })
        .collect();
    let fake = Arc::new(FakeTransport::new(vec![ok(tool_calls_reply(json!(
        seventeen
    )))]));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let error = provider
        .chat(&messages(), None)
        .expect_err("17 calls must be rejected");
    assert!(
        error.message().contains("too many tool calls"),
        "{}",
        error.message()
    );
}

// ---------------------------------------------------------------------------
// Ollama buffered chat
// ---------------------------------------------------------------------------

#[test]
fn ollama_chat_sends_the_exact_request_and_parses_the_reply() {
    let server = MockServer::new(vec![MockResponse::json(
        200,
        json!({"message": {"content": "local ok"}}).to_string(),
    )]);
    let provider = OllamaChat::new(ChatConfig::new(
        OLLAMA_CHAT_PROVIDER_ID,
        server.url(""),
        "qwen2.5",
    ))
    .expect("build the loopback Ollama provider");

    let reply = provider
        .chat(&messages(), Some(&tools()))
        .expect("Ollama chat");

    assert_eq!(reply.text.as_deref(), Some("local ok"));
    assert!(reply.tool_calls.is_empty());
    assert_eq!(provider.provider_id(), OLLAMA_CHAT_PROVIDER_ID);
    assert_eq!(provider.model(), "qwen2.5");
    assert!(provider.supports_tools());
    assert!(provider.available());
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method(), "POST");
    assert_eq!(request.path(), "/api/chat");
    assert_eq!(request.header("user-agent"), Some(USER_AGENT));
    assert_eq!(
        request.header("authorization"),
        None,
        "a local Ollama server is anonymous by default"
    );
    assert_eq!(
        request.body_json(),
        json!({
            "model": "qwen2.5",
            "messages": messages_json(),
            "stream": false,
            "options": {"temperature": 0.0, "num_predict": 1024},
            "tools": [tool_schema()]
        })
    );
}

#[test]
fn ollama_defaults_to_the_local_endpoint_and_sends_a_key_only_when_present() {
    let env_guard = EnvVarGuard::set(KEY_ENV, TEST_KEY);
    let fake = Arc::new(FakeTransport::new(vec![
        ok(json!({"message": {"content": "ok"}})),
        ok(json!({"message": {"content": "ok"}})),
    ]));
    let provider = ollama_with(
        &fake,
        ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, "", "qwen2.5").with_api_key_env(KEY_ENV),
    );
    assert!(provider.available(), "Ollama stays usable without a key");
    provider.chat(&messages(), None).expect("keyed Ollama chat");
    drop(env_guard);
    let _missing = EnvVarGuard::remove(KEY_ENV);
    let anonymous = ollama_with(
        &fake,
        ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, "", "qwen2.5").with_api_key_env(KEY_ENV),
    );
    assert!(anonymous.available());
    anonymous
        .chat(&messages(), None)
        .expect("anonymous Ollama chat");

    let requests = fake.requests();
    assert_eq!(requests[0].url(), "http://127.0.0.1:11434/api/chat");
    assert_eq!(
        requests[0]
            .headers()
            .get("Authorization")
            .map(String::as_str),
        Some(format!("Bearer {TEST_KEY}").as_str())
    );
    assert!(
        !requests[1].headers().contains_key("Authorization"),
        "a missing environment key means no header"
    );
}

#[test]
fn ollama_parses_text_tool_calls_and_rejects_malformed_replies() {
    let cases = [
        (json!({"message": {}}), None),
        (json!({"message": {"content": null}}), None),
        (json!({"message": {"content": ""}}), Some("")),
        (json!({"message": {"content": "  "}}), Some("")),
        (json!({"message": {"content": " local "}}), Some("local")),
    ];
    for (response, expected) in cases {
        let fake = Arc::new(FakeTransport::new(vec![ok(response.clone())]));
        let provider = ollama_with(&fake, openai_config("http://127.0.0.1:9", "m"));
        let reply = provider
            .chat(&messages(), None)
            .unwrap_or_else(|error| panic!("{response} must parse: {error}"));
        assert_eq!(reply.text.as_deref(), expected, "{response}");
    }

    let tool_reply = json!({
        "message": {
            "content": "",
            "tool_calls": [{
                "function": {"name": "info_search", "arguments": {"query": "budget"}}
            }]
        }
    });
    let fake = Arc::new(FakeTransport::new(vec![ok(tool_reply)]));
    let provider = ollama_with(&fake, openai_config("http://127.0.0.1:9", "m"));
    let reply = provider.chat(&messages(), None).expect("Ollama tool calls");
    assert_eq!(reply.tool_calls.len(), 1);
    assert_eq!(reply.tool_calls[0].id, "call_0");
    assert_eq!(reply.tool_calls[0].name, "info_search");
    assert_eq!(
        reply.tool_calls[0].arguments,
        json_map(json!({"query": "budget"}))
    );

    for (label, response, expected) in [
        (
            "missing message",
            json!({}),
            "Ollama chat returned an invalid message",
        ),
        (
            "non-object message",
            json!({"message": 5}),
            "Ollama chat returned an invalid message",
        ),
        (
            "non-text content",
            json!({"message": {"content": 5}}),
            "non-text content",
        ),
        (
            "missing tool name",
            json!({"message": {"tool_calls": [{"function": {"arguments": {}}}]}}),
            "tool call has no name",
        ),
        (
            "bad tool arguments",
            json!({"message": {"tool_calls": [{
                "function": {"name": "info_search", "arguments": "{"}
            }]}}),
            "invalid tool arguments",
        ),
        (
            "non-object arguments",
            json!({"message": {"tool_calls": [{
                "function": {"name": "info_search", "arguments": 7}
            }]}}),
            "tool arguments must be an object",
        ),
    ] {
        let fake = Arc::new(FakeTransport::new(vec![ok(response)]));
        let provider = ollama_with(&fake, openai_config("http://127.0.0.1:9", "m"));
        let error = provider
            .chat(&messages(), None)
            .expect_err("a malformed Ollama reply must fail");
        assert_eq!(error.code(), ErrorCode::LlmProviderError, "{label}");
        assert!(
            error.message().contains(expected),
            "{label}: expected {expected:?} in {}",
            error.message()
        );
    }
}

// ---------------------------------------------------------------------------
// Availability, key precedence, message encoding and error safety
// ---------------------------------------------------------------------------

#[test]
fn provider_availability_requires_configuration_and_the_environment_key() {
    let missing = EnvVarGuard::remove(KEY_ENV);
    let fake = Arc::new(FakeTransport::new(Vec::new()));
    let keyed = openai_with(
        &fake,
        openai_config("http://127.0.0.1:9/v1", "m").with_api_key_env(KEY_ENV),
    );
    assert!(!keyed.available());
    let error = keyed
        .chat(&messages(), None)
        .expect_err("an unavailable provider must not send a request");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    assert_eq!(
        detail(&error, "provider"),
        &json!(OPENAI_COMPATIBLE_CHAT_PROVIDER_ID)
    );
    assert!(fake.requests().is_empty());

    assert!(!openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "")).available());
    assert!(!openai_with(&fake, openai_config("", "m")).available());
    drop(missing);

    let env_guard = EnvVarGuard::set(KEY_ENV, TEST_KEY);
    let fake = Arc::new(FakeTransport::new(vec![
        ok(choice(json!("ok"))),
        ok(choice(json!("ok"))),
    ]));
    let from_environment = openai_with(
        &fake,
        openai_config("http://127.0.0.1:9/v1", "m").with_api_key_env(KEY_ENV),
    );
    assert!(from_environment.available());
    from_environment
        .chat(&messages(), None)
        .expect("environment-keyed chat");
    let with_runtime_key = openai_with(
        &fake,
        openai_config("http://127.0.0.1:9/v1", "m").with_api_key_env(KEY_ENV),
    )
    .with_api_key("runtime-key");
    with_runtime_key
        .chat(&messages(), None)
        .expect("runtime-keyed chat");

    let requests = fake.requests();
    assert_eq!(
        requests[0]
            .headers()
            .get("Authorization")
            .map(String::as_str),
        Some(format!("Bearer {TEST_KEY}").as_str())
    );
    assert_eq!(
        requests[1]
            .headers()
            .get("Authorization")
            .map(String::as_str),
        Some("Bearer runtime-key"),
        "the explicit runtime key wins over the environment"
    );
    drop(env_guard);
}

#[test]
fn chat_rejects_invalid_messages_before_sending_and_serialises_structured_content() {
    let fake = Arc::new(FakeTransport::new(Vec::new()));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let invalid = [
        (json!({"content": "x"}), "invalid role"),
        (json!({"role": "hacker", "content": "x"}), "invalid role"),
        (
            json!({"role": "user", "content": "x".repeat(200_001)}),
            "too long",
        ),
        (
            json!({"role": "user", "content": "x", "tool_calls": "bad"}),
            "invalid tool_calls",
        ),
    ];
    for (message, expected) in invalid {
        let error = provider
            .chat(&[json_map(message.clone())], None)
            .expect_err("an invalid message must fail");
        assert_eq!(error.code(), ErrorCode::LlmError, "{message}");
        assert!(
            error.message().contains(expected),
            "{message}: {}",
            error.message()
        );
    }
    assert!(
        fake.requests().is_empty(),
        "invalid messages must never reach the transport"
    );

    let fake = Arc::new(FakeTransport::new(vec![ok(choice(json!("ok")))]));
    let provider = openai_with(&fake, openai_config("http://127.0.0.1:9/v1", "m"));
    let structured = vec![json_map(json!({
        "role": "user",
        "content": {"nested": true},
        "name": "alice",
        "tool_call_id": null
    }))];
    provider
        .chat(&structured, None)
        .expect("structured content");
    let requests = fake.requests();
    let body = requests[0].body().expect("body");
    let encoded = body
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|messages| messages.first())
        .and_then(Value::as_object)
        .expect("one encoded message");
    assert_eq!(
        encoded.get("content").and_then(Value::as_str),
        Some("{\"nested\":true}")
    );
    assert_eq!(encoded.get("name").and_then(Value::as_str), Some("alice"));
    assert!(encoded.get("tool_call_id").is_none());
}

#[test]
fn transport_errors_are_scrubbed_and_preserve_the_safe_status() {
    let env_guard = EnvVarGuard::set(KEY_ENV, TEST_KEY);
    let fake = Arc::new(FakeTransport::new(vec![
        Err(llm_error(
            format!("model endpoint returned HTTP 401: invalid {TEST_KEY}"),
            Some(401),
        )),
        Err(llm_error(
            format!(
                "model endpoint returned HTTP 402: key {TEST_KEY} at C:\\Users\\Alice\\private.db"
            ),
            Some(402),
        )),
        Err(llm_error(
            "model endpoint saw ftp://user:pass@models.example/v1 and failed",
            None,
        )),
    ]));
    let provider = openai_with(
        &fake,
        openai_config("http://127.0.0.1:9/v1", "m").with_api_key_env(KEY_ENV),
    )
    .with_api_key(TEST_KEY);

    let error = provider
        .chat(&messages(), None)
        .expect_err("an HTTP failure must surface");
    assert_eq!(error.code(), ErrorCode::LlmProviderError);
    assert_eq!(detail(&error, "status"), &json!(401));
    assert_eq!(
        detail(&error, "provider"),
        &json!(OPENAI_COMPATIBLE_CHAT_PROVIDER_ID)
    );
    assert!(
        error.message().contains("HTTP 401"),
        "a safe status prefix stays useful: {}",
        error.message()
    );
    assert!(error.message().contains("[redacted]"));
    assert!(!rendered(&error).contains(TEST_KEY));

    let path_error = provider
        .chat(&messages(), None)
        .expect_err("a path-bearing HTTP failure must surface");
    assert_eq!(detail(&path_error, "status"), &json!(402));
    let rendered_path = rendered(&path_error);
    for secret in [TEST_KEY, "Alice", "private.db"] {
        assert!(
            !rendered_path.contains(secret),
            "the error must not echo {secret:?}: {rendered_path}"
        );
    }

    let url_error = provider
        .chat(&messages(), None)
        .expect_err("a URL-credential failure must surface");
    let rendered_url = rendered(&url_error);
    for secret in ["user:pass", "models.example"] {
        assert!(
            !rendered_url.contains(secret),
            "the error must not echo {secret:?}: {rendered_url}"
        );
    }
    assert!(
        rendered_url.contains("<url>") || rendered_url.contains("<path>"),
        "an untrusted URL must be replaced by a fixed placeholder: {rendered_url}"
    );
    drop(env_guard);
}

#[test]
fn provider_debug_is_log_safe() {
    let fake = Arc::new(FakeTransport::new(Vec::new()));
    let provider = openai_with(
        &fake,
        ChatConfig::new(
            OPENCODE_GO_CHAT_PROVIDER_ID,
            "https://user:pass@models.example/v1",
            "C:\\Users\\Alice\\models\\private.bin",
        )
        .with_api_key_env("SECRET_ENV_NAME"),
    )
    .with_api_key(TEST_KEY);
    let config = provider.config().clone();
    for rendered in [format!("{provider:?}"), format!("{config:?}")] {
        for secret in [
            TEST_KEY,
            "user:pass",
            "models.example",
            "127.0.0.1",
            "Alice",
            "private.bin",
            "SECRET_ENV_NAME",
        ] {
            assert!(
                !rendered.contains(secret),
                "Debug must not contain {secret:?}: {rendered}"
            );
        }
    }

    let ollama = ollama_with(
        &fake,
        ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, "", "C:\\private\\m.bin"),
    );
    let rendered_ollama = format!("{ollama:?}");
    assert!(!rendered_ollama.contains("private"), "{rendered_ollama}");
    assert!(!rendered_ollama.contains("m.bin"), "{rendered_ollama}");

    let path_provider = openai_with(
        &fake,
        ChatConfig::new("C:\\Users\\Alice\\provider", "http://127.0.0.1:9/v1", ""),
    );
    assert!(!path_provider.available());
    let error = path_provider
        .chat(&messages(), None)
        .expect_err("an unconfigured provider must fail");
    assert_eq!(detail(&error, "provider"), &json!("<path>"));
    assert!(!rendered(&error).contains("Alice"));
    assert!(!format!("{path_provider:?}").contains("Alice"));
}

#[test]
fn a_loopback_timeout_is_reported_as_a_scrubbed_provider_error() {
    let server = MockServer::new(vec![MockResponse::json(
        200,
        choice(json!("late")).to_string(),
    )
    .with_header_delay(Duration::from_millis(500))]);
    let provider =
        OpenAICompatibleChat::new(openai_config(server.url("/v1"), "m").with_timeout_seconds(0.05))
            .expect("build the provider");
    let error = provider
        .chat(&messages(), None)
        .expect_err("the delayed server must time out");
    assert_eq!(error.code(), ErrorCode::LlmProviderError);
    assert!(error.message().contains("timed out"), "{}", error.message());
}

// ---------------------------------------------------------------------------
// Model discovery
// ---------------------------------------------------------------------------

#[test]
fn discover_models_openai_request_and_cleanup() {
    let server = MockServer::new(vec![MockResponse::json(
        200,
        json!({
            "object": "list",
            "data": [
                {"id": " zeta "},
                {"id": "alpha"},
                {"id": "alpha"},
                {"id": ""},
                {"id": 7},
                {"id": "beta"}
            ]
        })
        .to_string(),
    )]);
    let models = discover_models(
        OPENCODE_GO_CHAT_PROVIDER_ID,
        &server.url("/v1"),
        "",
        Some("draft-key"),
    )
    .expect("discover OpenAI models");
    assert_eq!(models, vec!["alpha", "beta", "zeta"]);

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method(), "GET");
    assert_eq!(request.path(), "/v1/models");
    assert_eq!(request.header("user-agent"), Some(USER_AGENT));
    assert_eq!(request.header("accept"), Some("application/json"));
    assert_eq!(request.header("authorization"), Some("Bearer draft-key"));
    assert!(request
        .header(OPENCODE_SESSION_HEADER)
        .is_some_and(|session| session.starts_with(OPENCODE_SESSION_PREFIX)));
    assert!(
        !request.has_body(),
        "a model-discovery GET must not send a body"
    );
}

#[test]
fn discover_models_ollama_tags_and_empty_lists() {
    let server = MockServer::new(vec![
        MockResponse::json(
            200,
            json!({
                "models": [
                    {"name": "qwen2.5:7b", "model": "qwen2.5:7b"},
                    {"name": "llama3.2:3b"},
                    {"name": ""},
                    {"model": "qwen2.5:7b"},
                    {"name": 5, "model": "phi4:14b"}
                ]
            })
            .to_string(),
        ),
        MockResponse::json(200, json!({"models": []}).to_string()),
    ]);
    let models =
        discover_models(" OLLAMA ", &server.url(""), "", None).expect("discover Ollama models");
    assert_eq!(models, vec!["llama3.2:3b", "phi4:14b", "qwen2.5:7b"]);
    let empty =
        discover_models("ollama", &server.url(""), "", None).expect("an empty model list is valid");
    assert!(empty.is_empty());

    let requests = server.requests();
    assert_eq!(requests[0].method(), "GET");
    assert_eq!(requests[0].path(), "/api/tags");
    assert_eq!(requests[0].header("user-agent"), Some(USER_AGENT));
    assert_eq!(requests[0].header("authorization"), None);
}

#[test]
fn discover_models_validates_provider_endpoint_and_response() {
    let fake = Arc::new(FakeTransport::new(Vec::new()));
    let injected: Arc<dyn HttpTransport> = fake.clone();

    let online = discover_models_with_transport(
        "bogus",
        "http://127.0.0.1:9/v1",
        "",
        None,
        MODEL_DISCOVERY_TIMEOUT_SECONDS,
        injected.clone(),
    )
    .expect_err("an unknown provider must fail");
    assert_eq!(online.code(), ErrorCode::InvalidRagSettings);
    assert_eq!(detail(&online, "provider"), &json!("bogus"));

    let path_provider = discover_models_with_transport(
        "C:\\Users\\Alice\\provider",
        "http://127.0.0.1:9/v1",
        "",
        None,
        MODEL_DISCOVERY_TIMEOUT_SECONDS,
        injected.clone(),
    )
    .expect_err("a path-shaped provider must fail");
    assert_eq!(path_provider.code(), ErrorCode::InvalidRagSettings);
    assert_eq!(detail(&path_provider, "provider"), &json!("<path>"));
    assert!(!rendered(&path_provider).contains("Alice"));

    let offline = discover_models_with_transport(
        "none",
        "http://127.0.0.1:9/v1",
        "",
        None,
        MODEL_DISCOVERY_TIMEOUT_SECONDS,
        injected.clone(),
    )
    .expect_err("offline mode has no discovery");
    assert_eq!(offline.code(), ErrorCode::LlmUnavailable);

    let missing_endpoint = discover_models_with_transport(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        "",
        "",
        None,
        MODEL_DISCOVERY_TIMEOUT_SECONDS,
        injected.clone(),
    )
    .expect_err("an OpenAI-compatible discovery needs a base URL");
    assert_eq!(missing_endpoint.code(), ErrorCode::LlmUnavailable);

    for (base_url, env_name) in [
        ("ftp://models.example/v1", ""),
        ("http://127.0.0.1:9/v1", "bad name"),
    ] {
        let error = discover_models_with_transport(
            OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
            base_url,
            env_name,
            None,
            MODEL_DISCOVERY_TIMEOUT_SECONDS,
            injected.clone(),
        )
        .expect_err("an invalid draft must fail");
        assert_eq!(error.code(), ErrorCode::InvalidRagSettings, "{base_url}");
    }

    let timeout_error = discover_models_with_transport(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        "http://127.0.0.1:9/v1",
        "",
        None,
        0.0,
        injected.clone(),
    )
    .expect_err("a non-positive timeout must fail");
    assert_eq!(timeout_error.code(), ErrorCode::InvalidRagSettings);

    for (provider, response, expected) in [
        (
            OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
            json!({}),
            "invalid model list",
        ),
        (
            OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
            json!({"data": "nope"}),
            "invalid model list",
        ),
        (OLLAMA_CHAT_PROVIDER_ID, json!({}), "invalid model list"),
        (
            OLLAMA_CHAT_PROVIDER_ID,
            json!({"models": {}}),
            "invalid model list",
        ),
    ] {
        let fake = Arc::new(FakeTransport::new(vec![ok(response)]));
        let injected: Arc<dyn HttpTransport> = fake.clone();
        let error = discover_models_with_transport(
            provider,
            "http://127.0.0.1:9/v1",
            "",
            None,
            MODEL_DISCOVERY_TIMEOUT_SECONDS,
            injected,
        )
        .expect_err("an invalid model list must fail");
        assert_eq!(error.code(), ErrorCode::LlmProviderError, "{provider}");
        assert!(error.message().contains(expected), "{}", error.message());
    }

    let server = MockServer::new(vec![MockResponse::json(
        500,
        "provider failed with sk-live-secret at C:\\Users\\Alice\\private.db",
    )]);
    let error = discover_models(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        &server.url("/v1"),
        "",
        Some("sk-live-secret"),
    )
    .expect_err("HTTP 500 must fail");
    assert_eq!(error.code(), ErrorCode::LlmProviderError);
    assert_eq!(detail(&error, "status"), &json!(500));
    let rendered = rendered(&error);
    for secret in ["sk-live-secret", "Alice", "private.db"] {
        assert!(
            !rendered.contains(secret),
            "the discovery error must not echo {secret:?}: {rendered}"
        );
    }
}

#[test]
fn discover_models_sorts_deduplicates_and_caps_at_500() {
    let mut ids: Vec<String> = (0..520)
        .map(|index| format!("model-{:03}", 519 - index))
        .collect();
    ids.push("model-000".to_owned());
    let data: Vec<Value> = ids.iter().map(|id| json!({"id": id})).collect();
    let body = json!({"data": data}).to_string();
    let split = body.len() / 2;
    assert!(body.is_char_boundary(split));
    let server = MockServer::new(vec![MockResponse::bytes(
        200,
        vec![
            body.as_bytes()[..split].to_vec(),
            body.as_bytes()[split..].to_vec(),
        ],
        Duration::ZERO,
    )]);

    let models = discover_models(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        &server.url("/v1"),
        "",
        None,
    )
    .expect("a large model list");

    assert_eq!(models.len(), 500);
    assert_eq!(models.first().map(String::as_str), Some("model-000"));
    assert_eq!(models.last().map(String::as_str), Some("model-499"));
    assert!(!models.contains(&"model-519".to_owned()));
}

#[test]
fn model_operations_use_the_http_module_timeouts() {
    let fake = Arc::new(FakeTransport::new(vec![
        ok(json!({"data": [{"id": "m"}]})),
        ok(choice(json!(""))),
    ]));
    let injected: Arc<dyn HttpTransport> = fake.clone();

    discover_models_with_transport(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        "http://127.0.0.1:9/v1",
        "",
        None,
        MODEL_DISCOVERY_TIMEOUT_SECONDS,
        injected.clone(),
    )
    .expect("discovery through the fake");
    let probe = probe_chat_with_transport(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        "m",
        "http://127.0.0.1:9/v1",
        "",
        None,
        ReasoningEffort::Auto,
        CONNECTION_PROBE_TIMEOUT_SECONDS,
        injected,
    )
    .expect("probe through the fake");
    assert_eq!(probe.reply, "");

    let requests = fake.requests();
    assert_eq!(MODEL_DISCOVERY_TIMEOUT_SECONDS, 20.0);
    assert_eq!(CONNECTION_PROBE_TIMEOUT_SECONDS, 45.0);
    assert_eq!(
        requests[0].timeout_seconds(),
        MODEL_DISCOVERY_TIMEOUT_SECONDS
    );
    assert_eq!(
        requests[1].timeout_seconds(),
        CONNECTION_PROBE_TIMEOUT_SECONDS
    );
}

// ---------------------------------------------------------------------------
// Connection probes
// ---------------------------------------------------------------------------

#[test]
fn probe_chat_sends_one_minimal_openai_request() {
    let server = MockServer::new(vec![
        MockResponse::json(200, choice(json!("pong")).to_string()),
        MockResponse::json(200, choice(json!("")).to_string()),
        MockResponse::json(200, choice(Value::Null).to_string()),
    ]);
    let probe = probe_chat(
        OPENCODE_GO_CHAT_PROVIDER_ID,
        "deepseek-v4.1-flash",
        &server.url("/v1"),
        "",
        Some("probe-key"),
        ReasoningEffort::Auto,
    )
    .expect("OpenAI-compatible probe");
    assert_eq!(
        probe,
        ChatProbe {
            provider: OPENCODE_GO_CHAT_PROVIDER_ID.to_owned(),
            model: "deepseek-v4.1-flash".to_owned(),
            reply: "pong".to_owned(),
        }
    );
    let empty = probe_chat(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        "m",
        &server.url("/v1"),
        "",
        None,
        ReasoningEffort::Auto,
    )
    .expect("an empty reply is a successful probe");
    assert_eq!(empty.reply, "");
    let missing = probe_chat(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        "m",
        &server.url("/v1"),
        "",
        None,
        ReasoningEffort::Auto,
    )
    .expect("a missing reply is an empty successful probe");
    assert_eq!(missing.reply, "");

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    let request = &requests[0];
    assert_eq!(request.method(), "POST");
    assert_eq!(request.path(), "/v1/chat/completions");
    assert_eq!(request.header("user-agent"), Some(USER_AGENT));
    assert_eq!(request.header("authorization"), Some("Bearer probe-key"));
    assert!(request
        .header(OPENCODE_SESSION_HEADER)
        .is_some_and(|session| session.starts_with(OPENCODE_SESSION_PREFIX)));
    assert_eq!(
        request.body_json(),
        json!({
            "model": "deepseek-v4.1-flash",
            "messages": [{"role": "user", "content": PROBE_MESSAGE}],
            "temperature": 0.0,
            "max_tokens": 16
        })
    );
    let body = request.body_json();
    let object = body.as_object().expect("a JSON object");
    assert_eq!(
        object.len(),
        4,
        "the probe must not send extra fields: {body}"
    );
    assert!(
        body.get("stream").is_none(),
        "the probe must stay a buffered request"
    );
}

#[test]
fn probe_chat_ollama_and_validation() {
    let server = MockServer::new(vec![MockResponse::json(
        200,
        json!({"message": {"content": "local pong"}}).to_string(),
    )]);
    let probe = probe_chat(
        "ollama",
        "qwen2.5",
        &server.url(""),
        "",
        None,
        ReasoningEffort::Auto,
    )
    .expect("Ollama probe");
    assert_eq!(
        probe,
        ChatProbe {
            provider: "ollama".to_owned(),
            model: "qwen2.5".to_owned(),
            reply: "local pong".to_owned(),
        }
    );
    let requests = server.requests();
    assert_eq!(requests[0].path(), "/api/chat");
    assert_eq!(requests[0].header("authorization"), None);
    assert_eq!(
        requests[0].body_json(),
        json!({
            "model": "qwen2.5",
            "messages": [{"role": "user", "content": PROBE_MESSAGE}],
            "stream": false,
            "options": {"temperature": 0.0, "num_predict": 16}
        })
    );

    for (provider, model, base_url, expected) in [
        (
            OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
            "",
            "http://127.0.0.1:9/v1",
            ErrorCode::InvalidRagSettings,
        ),
        (
            "bogus",
            "m",
            "http://127.0.0.1:9/v1",
            ErrorCode::InvalidRagSettings,
        ),
        (
            "none",
            "m",
            "http://127.0.0.1:9/v1",
            ErrorCode::LlmUnavailable,
        ),
        (
            OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
            "m",
            "ftp://models.example/v1",
            ErrorCode::InvalidRagSettings,
        ),
        (
            OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
            "m",
            "",
            ErrorCode::LlmUnavailable,
        ),
    ] {
        let error = probe_chat(provider, model, base_url, "", None, ReasoningEffort::Auto)
            .expect_err("an invalid probe draft must fail");
        assert_eq!(error.code(), expected, "{provider} {model} {base_url}");
    }
}

#[test]
fn probe_errors_are_scrubbed_and_keep_the_provider_status() {
    let fake = Arc::new(FakeTransport::new(vec![Err(llm_error(
        format!("model endpoint returned HTTP 402: key {TEST_KEY} at C:\\Users\\Alice\\private.db"),
        Some(402),
    ))]));
    let injected: Arc<dyn HttpTransport> = fake.clone();
    let error = probe_chat_with_transport(
        OPENCODE_GO_CHAT_PROVIDER_ID,
        "m",
        "http://127.0.0.1:9/v1",
        "",
        Some(TEST_KEY),
        ReasoningEffort::Auto,
        CONNECTION_PROBE_TIMEOUT_SECONDS,
        injected,
    )
    .expect_err("a failed probe must surface the provider error");
    assert_eq!(error.code(), ErrorCode::LlmProviderError);
    assert_eq!(detail(&error, "status"), &json!(402));
    let rendered = rendered(&error);
    for secret in [TEST_KEY, "Alice", "private.db"] {
        assert!(
            !rendered.contains(secret),
            "the probe error must not echo {secret:?}: {rendered}"
        );
    }
}

#[test]
fn model_operations_never_touch_the_file_system() {
    let temp = TempDataDir::new();
    let fake = Arc::new(FakeTransport::new(vec![
        ok(json!({"data": [{"id": "m"}]})),
        ok(choice(json!("pong"))),
    ]));
    let injected: Arc<dyn HttpTransport> = fake.clone();
    discover_models_with_transport(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        "http://127.0.0.1:9/v1",
        "",
        None,
        MODEL_DISCOVERY_TIMEOUT_SECONDS,
        injected.clone(),
    )
    .expect("discovery");
    probe_chat_with_transport(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        "m",
        "http://127.0.0.1:9/v1",
        "",
        None,
        ReasoningEffort::Auto,
        CONNECTION_PROBE_TIMEOUT_SECONDS,
        injected,
    )
    .expect("probe");
    let entries = std::fs::read_dir(temp.path())
        .expect("read the temporary data directory")
        .count();
    assert_eq!(entries, 0, "model operations must persist nothing");
}

#[test]
fn max_probe_reply_chars_bounds_the_returned_reply() {
    let long_reply = "y".repeat(MAX_PROBE_REPLY_CHARS + 50);
    let fake = Arc::new(FakeTransport::new(vec![ok(choice(json!(long_reply)))]));
    let injected: Arc<dyn HttpTransport> = fake.clone();
    let probe = probe_chat_with_transport(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        "m",
        "http://127.0.0.1:9/v1",
        "",
        None,
        ReasoningEffort::Auto,
        CONNECTION_PROBE_TIMEOUT_SECONDS,
        injected,
    )
    .expect("probe");
    assert_eq!(probe.reply.len(), MAX_PROBE_REPLY_CHARS);
}

#[test]
fn reasoning_effort_is_forwarded_only_when_it_is_not_auto() {
    // OpenAI-compatible / OpenCode Go: the top-level `reasoning_effort` field.
    let server = MockServer::new(vec![
        MockResponse::json(200, choice(json!("high")).to_string()),
        MockResponse::json(200, choice(json!("auto")).to_string()),
    ]);
    let config = ChatConfig::new(
        OPENCODE_GO_CHAT_PROVIDER_ID,
        server.url("/v1"),
        "test-model",
    )
    .with_timeout_seconds(5.0)
    .with_reasoning_effort(ReasoningEffort::High);
    let provider = OpenAICompatibleChat::new(config).expect("loopback provider");
    provider.chat(&messages(), None).expect("effort chat");
    let automatic = OpenAICompatibleChat::new(
        ChatConfig::new(
            OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
            server.url("/v1"),
            "test-model",
        )
        .with_timeout_seconds(5.0),
    )
    .expect("auto provider");
    automatic.chat(&messages(), None).expect("auto chat");

    let requests = server.requests();
    let body = requests[0].body_json();
    assert_eq!(body["reasoning_effort"], json!("high"));
    assert_eq!(body.as_object().expect("body object").len(), 5);
    let auto_body = requests[1].body_json();
    assert!(
        auto_body.get("reasoning_effort").is_none(),
        "auto must not send the field: {auto_body}"
    );

    // Ollama: the dialect's own top-level `think` field.
    let server = MockServer::new(vec![
        MockResponse::json(200, json!({"message": {"content": "high"}}).to_string()),
        MockResponse::json(200, json!({"message": {"content": "auto"}}).to_string()),
    ]);
    let provider = OllamaChat::new(
        ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, server.url(""), "qwen2.5")
            .with_timeout_seconds(5.0)
            .with_reasoning_effort(ReasoningEffort::Max),
    )
    .expect("Ollama provider");
    provider.chat(&messages(), None).expect("effort chat");
    let automatic = OllamaChat::new(
        ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, server.url(""), "qwen2.5")
            .with_timeout_seconds(5.0),
    )
    .expect("auto Ollama provider");
    automatic.chat(&messages(), None).expect("auto chat");

    let requests = server.requests();
    let body = requests[0].body_json();
    assert_eq!(body["think"], json!("max"));
    let auto_body = requests[1].body_json();
    assert!(
        auto_body.get("think").is_none(),
        "auto must not send think: {auto_body}"
    );
    assert!(auto_body.get("options").is_some());
}

#[test]
fn the_connection_probe_uses_the_draft_reasoning_effort() {
    let server = MockServer::new(vec![
        MockResponse::json(200, choice(json!("high")).to_string()),
        MockResponse::json(200, json!({"message": {"content": "low"}}).to_string()),
    ]);
    probe_chat(
        OPENAI_COMPATIBLE_CHAT_PROVIDER_ID,
        "m",
        &server.url("/v1"),
        "",
        None,
        ReasoningEffort::High,
    )
    .expect("high probe");
    probe_chat(
        "ollama",
        "qwen2.5",
        &server.url(""),
        "",
        None,
        ReasoningEffort::Low,
    )
    .expect("low probe");

    let requests = server.requests();
    assert_eq!(requests[0].body_json()["reasoning_effort"], json!("high"));
    assert_eq!(requests[1].body_json()["think"], json!("low"));
}

// ---------------------------------------------------------------------------
// Settings wiring for T7
// ---------------------------------------------------------------------------

#[test]
fn build_chat_provider_wires_the_active_kind() {
    let fake = Arc::new(FakeTransport::new(vec![ok(choice(json!("ok")))]));
    let injected: Arc<dyn HttpTransport> = fake.clone();
    let offline = build_chat_provider_with_transport(&LlmSettings::default(), None, injected)
        .expect("offline settings are valid");
    assert!(offline.is_none());

    let go = LlmSettings {
        provider: Some(ProviderKind::OpencodeGo),
        ..LlmSettings::default()
    };
    let injected: Arc<dyn HttpTransport> = fake.clone();
    let provider =
        build_chat_provider_with_transport(&go, Some("runtime-key".to_owned()), injected)
            .expect("Go settings build")
            .expect("a live provider");
    assert_eq!(provider.provider_id(), OPENCODE_GO_CHAT_PROVIDER_ID);
    assert_eq!(provider.model(), "deepseek-v4.1-flash");
    assert!(provider.supports_tools());
    provider.chat(&messages(), None).expect("Go chat");
    let requests = fake.requests();
    assert_eq!(
        requests[0].url(),
        "https://opencode.ai/inference/go/openai/v1/chat/completions"
    );
    assert_eq!(
        requests[0]
            .headers()
            .get("Authorization")
            .map(String::as_str),
        Some("Bearer runtime-key")
    );
    assert!(requests[0].headers().contains_key(OPENCODE_SESSION_HEADER));

    let ollama_settings = LlmSettings {
        provider: Some(ProviderKind::Ollama),
        model: "qwen2.5".to_owned(),
        ..LlmSettings::default()
    };
    let fake_for_ollama = Arc::new(FakeTransport::new(vec![ok(json!({
        "message": {"content": "local"}
    }))]));
    let injected: Arc<dyn HttpTransport> = fake_for_ollama.clone();
    let provider = build_chat_provider_with_transport(&ollama_settings, None, injected)
        .expect("Ollama settings build")
        .expect("a live provider");
    assert_eq!(provider.provider_id(), OLLAMA_CHAT_PROVIDER_ID);
    provider.chat(&messages(), None).expect("Ollama chat");
    let requests = fake_for_ollama.requests();
    assert_eq!(requests[0].url(), "http://127.0.0.1:11434/api/chat");

    let invalid = LlmSettings {
        provider: Some(ProviderKind::OpenAiCompatible),
        model: "m".to_owned(),
        ..LlmSettings::default()
    };
    let fake = Arc::new(FakeTransport::new(Vec::new()));
    let injected: Arc<dyn HttpTransport> = fake.clone();
    let error = build_chat_provider_with_transport(&invalid, None, injected)
        .err()
        .expect("an OpenAI-compatible provider needs a base URL");
    assert_eq!(error.code(), ErrorCode::ValidationError);
}

#[test]
fn multimodal_messages_encode_per_dialect_and_track_remote_locality() {
    let multimodal = vec![json_map(json!({
        "role": "user",
        "content": [
            {"type": "text", "text": "Look at this screenshot"},
            {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,/9j/4AAQ", "detail": "low"}}
        ]
    }))];

    let openai_fake = Arc::new(FakeTransport::new(vec![ok(choice(json!("seen")))]));
    let openai_provider = build_chat_provider_with_transport(
        &LlmSettings {
            provider: Some(ProviderKind::OpenAiCompatible),
            base_url: "http://127.0.0.1:8080/v1".to_owned(),
            model: "gpt-4o".to_owned(),
            vision_enabled: true,
            ..LlmSettings::default()
        },
        None,
        openai_fake.clone(),
    )
    .expect("build openai")
    .expect("provider");
    assert!(openai_provider.supports_vision());
    assert!(
        openai_provider.is_remote(),
        "OpenAI-compatible transport must conservatively count as remote"
    );
    openai_provider
        .chat(&multimodal, None)
        .expect("openai vision chat");
    let openai_requests = openai_fake.requests();
    let openai_body = openai_requests[0].body().expect("openai request body");
    assert_eq!(
        openai_body["messages"][0]["content"][1]["image_url"]["url"],
        json!("data:image/jpeg;base64,/9j/4AAQ")
    );

    let ollama_fake = Arc::new(FakeTransport::new(vec![ok(
        json!({"message": {"content": "ok"}}),
    )]));
    let ollama_local = build_chat_provider_with_transport(
        &LlmSettings {
            provider: Some(ProviderKind::Ollama),
            base_url: "http://127.0.0.1:11434".to_owned(),
            model: "qwen2.5vl".to_owned(),
            vision_enabled: false,
            ..LlmSettings::default()
        },
        None,
        ollama_fake.clone(),
    )
    .expect("build ollama")
    .expect("provider");
    assert!(!ollama_local.supports_vision());
    assert!(!ollama_local.is_remote());
    ollama_local
        .chat(&multimodal, None)
        .expect("ollama vision chat");
    let ollama_requests = ollama_fake.requests();
    let ollama_body = ollama_requests[0].body().expect("ollama request body");
    assert_eq!(
        ollama_body["messages"][0]["content"],
        json!("Look at this screenshot")
    );
    assert_eq!(ollama_body["messages"][0]["images"], json!(["/9j/4AAQ"]));

    let ollama_remote = build_chat_provider_with_transport(
        &LlmSettings {
            provider: Some(ProviderKind::Ollama),
            base_url: "https://ollama.example.test".to_owned(),
            model: "qwen2.5vl".to_owned(),
            ..LlmSettings::default()
        },
        None,
        Arc::new(FakeTransport::new(vec![])),
    )
    .expect("build remote ollama")
    .expect("provider");
    assert!(ollama_remote.is_remote());
}
