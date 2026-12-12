//! Integration tests for the OpenAI-compatible and Ollama embedding providers.
//!
//! The exact HTTP wire contract is asserted against a scripted loopback server
//! (method, path, JSON body, headers, batch boundaries and order); response
//! parsing/error branches that do not need a socket use an in-memory
//! `HttpTransport`. No test opens a real external connection, reads a database
//! or writes a real user data directory, and every request body assertion proves
//! only the caller-provided texts leave the process.

mod support;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use inflow_domain::error::{ErrorCode, IwError};
use inflow_domain::models::JsonMap;
use inflow_rag::contracts::EmbeddingProvider;
use inflow_rag::embeddings::{
    build_embedding_provider, build_embedding_provider_from_name,
    build_embedding_provider_with_transport, OllamaEmbedding, OpenAICompatibleEmbedding,
    RemoteEmbeddingConfig, DEFAULT_EMBED_BATCH_SIZE, DEFAULT_OLLAMA_EMBEDDING_DIMENSIONS,
    DEFAULT_OLLAMA_EMBEDDING_MODEL, DEFAULT_REMOTE_EMBEDDING_TIMEOUT_SECONDS, MAX_EMBEDDING_TEXTS,
    MAX_EMBEDDING_TEXT_CHARS, MAX_EMBED_BATCH, OLLAMA_PROVIDER_ID, OPENAI_COMPATIBLE_PROVIDER_ID,
};
use inflow_rag::http::{
    HttpRequest, HttpTransport, ReqwestTransport, MAX_HTTP_BODY_BYTES, USER_AGENT,
};
use inflow_rag::settings::{EmbeddingDevice, EmbeddingProviderKind, EmbeddingSettings};
use inflow_storage::vectors::{blob_to_vector, vector_to_blob, Embedder};
use inflow_testkit::EnvVarGuard;
use serde_json::{json, Value};
use support::{MockResponse, MockServer};

const TEST_KEY_ENV: &str = "INFOWORLD_TEST_REMOTE_EMBEDDING_KEY";
const TEST_KEY_VALUE: &str = "test-only-secret";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// In-memory transport that records requests and replays scripted results.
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
}

impl HttpTransport for FakeTransport {
    fn get_json(&self, _request: &HttpRequest) -> inflow_domain::error::Result<JsonMap> {
        panic!("embedding providers never issue JSON GET requests");
    }

    fn post_json(&self, request: &HttpRequest) -> inflow_domain::error::Result<JsonMap> {
        self.requests
            .lock()
            .expect("request log lock")
            .push(request.clone());
        self.responses
            .lock()
            .expect("response queue lock")
            .pop_front()
            .expect("a scripted embedding response")
    }

    fn post_stream(
        &self,
        _request: &HttpRequest,
        _on_line: &mut dyn FnMut(&str),
        _cancel: &dyn Fn() -> bool,
    ) -> inflow_domain::error::Result<()> {
        panic!("embedding providers never stream responses");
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

fn unit_vector(length: usize, position: usize) -> Vec<f64> {
    let mut vector = vec![0.0; length];
    if let Some(component) = vector.get_mut(position) {
        *component = 1.0;
    }
    vector
}

fn openai_payload(count: usize, dimensions: usize) -> Value {
    openai_payload_with_indices(count, dimensions, false)
}

fn reversed_openai_payload(count: usize, dimensions: usize) -> Value {
    openai_payload_with_indices(count, dimensions, true)
}

fn openai_payload_with_indices(count: usize, dimensions: usize, reversed: bool) -> Value {
    let indices: Vec<usize> = if reversed {
        (0..count).rev().collect()
    } else {
        (0..count).collect()
    };
    let data: Vec<Value> = indices
        .into_iter()
        .map(|index| json!({"index": index, "embedding": unit_vector(dimensions, index)}))
        .collect();
    json!({"data": data})
}

fn ollama_payload(count: usize, dimensions: usize) -> Value {
    let embeddings: Vec<Value> = (0..count)
        .map(|index| json!(unit_vector(dimensions, index)))
        .collect();
    json!({"embeddings": embeddings})
}

fn openai_config(base_url: impl Into<String>, dimensions: u32) -> RemoteEmbeddingConfig {
    RemoteEmbeddingConfig::openai_compatible(base_url, "embed-model", dimensions)
}

fn ollama_config(base_url: impl Into<String>, dimensions: u32) -> RemoteEmbeddingConfig {
    RemoteEmbeddingConfig::ollama_with(base_url, "bge-m3", dimensions)
}

fn openai_with(
    transport: &Arc<FakeTransport>,
    config: RemoteEmbeddingConfig,
) -> OpenAICompatibleEmbedding {
    let injected: Arc<dyn HttpTransport> = transport.clone();
    OpenAICompatibleEmbedding::with_transport(config, injected).expect("build the test provider")
}

fn ollama_with(transport: &Arc<FakeTransport>, config: RemoteEmbeddingConfig) -> OllamaEmbedding {
    let injected: Arc<dyn HttpTransport> = transport.clone();
    OllamaEmbedding::with_transport(config, injected).expect("build the test provider")
}

fn assert_unit(vector: &[f32]) {
    let norm = vector
        .iter()
        .map(|component| f64::from(*component) * f64::from(*component))
        .sum::<f64>()
        .sqrt();
    assert!(
        (norm - 1.0).abs() < 1e-6,
        "every remote vector must be L2-normalised, norm was {norm}"
    );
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

// ---------------------------------------------------------------------------
// Availability and key handling
// ---------------------------------------------------------------------------

#[test]
fn openai_availability_requires_endpoint_model_and_a_present_environment_key() {
    let transport = Arc::new(FakeTransport::new(Vec::new()));
    {
        let _guard = EnvVarGuard::remove(TEST_KEY_ENV);
        let missing_model = openai_with(
            &transport,
            RemoteEmbeddingConfig::openai_compatible("http://127.0.0.1:9/v1", "", 16),
        );
        assert!(!missing_model.available());
        let missing_url = openai_with(
            &transport,
            RemoteEmbeddingConfig::openai_compatible("", "embed-model", 16),
        );
        assert!(!missing_url.available());
        let keyed = openai_with(
            &transport,
            openai_config("http://127.0.0.1:9/v1", 16).with_api_key_env(TEST_KEY_ENV),
        );
        assert!(
            !keyed.available(),
            "a configured but missing env key is unavailable"
        );
        let error = keyed
            .embed(&["hello".to_owned()])
            .expect_err("an unavailable provider must not send a request");
        assert_eq!(error.code(), ErrorCode::EmbeddingUnavailable);
        assert_eq!(
            detail(&error, "provider"),
            &json!(OPENAI_COMPATIBLE_PROVIDER_ID)
        );
        assert!(transport.requests().is_empty());
    }
    let _guard = EnvVarGuard::set(TEST_KEY_ENV, TEST_KEY_VALUE);
    let keyed = openai_with(
        &transport,
        openai_config("http://127.0.0.1:9/v1", 16).with_api_key_env(TEST_KEY_ENV),
    );
    assert!(keyed.available());
}

#[test]
fn openai_requests_carry_authorization_only_when_the_key_is_present() {
    let _guard = EnvVarGuard::set(TEST_KEY_ENV, TEST_KEY_VALUE);
    let server = MockServer::new(vec![MockResponse::json(
        200,
        openai_payload(1, 16).to_string(),
    )]);
    let config = openai_config(server.url("/v1"), 16).with_api_key_env(TEST_KEY_ENV);
    let transport: Arc<dyn HttpTransport> = Arc::new(ReqwestTransport::new().expect("transport"));
    let provider = OpenAICompatibleEmbedding::with_transport(config, transport).expect("provider");
    provider.embed(&["one".to_owned()]).expect("embed one text");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("authorization"),
        Some(format!("Bearer {TEST_KEY_VALUE}").as_str())
    );
    assert_eq!(requests[0].header("user-agent"), Some(USER_AGENT));
}

// ---------------------------------------------------------------------------
// OpenAI-compatible requests: exact body, batches and order
// ---------------------------------------------------------------------------

#[test]
fn openai_sends_batched_requests_and_restores_the_index_order() {
    let _guard = EnvVarGuard::set(TEST_KEY_ENV, TEST_KEY_VALUE);
    let server = MockServer::new(vec![
        MockResponse::json(200, reversed_openai_payload(2, 16).to_string()),
        MockResponse::json(200, reversed_openai_payload(2, 16).to_string()),
        MockResponse::json(200, reversed_openai_payload(1, 16).to_string()),
    ]);
    let config = openai_config(server.url("/v1"), 16)
        .with_api_key_env(TEST_KEY_ENV)
        .with_batch_size(2)
        .with_timeout_seconds(12.5);
    let transport: Arc<dyn HttpTransport> = Arc::new(ReqwestTransport::new().expect("transport"));
    let provider = OpenAICompatibleEmbedding::with_transport(config, transport).expect("provider");
    let texts: Vec<String> = ["one", "two", "three", "four", "five"]
        .iter()
        .map(|text| (*text).to_owned())
        .collect();

    let vectors = provider.embed(&texts).expect("embed all batches");

    assert_eq!(vectors.len(), 5);
    for vector in &vectors {
        assert_eq!(vector.len(), 16);
        assert_unit(vector);
    }
    for (vector, position) in vectors.iter().zip([0, 1, 0, 1, 0]) {
        assert!(
            (vector[position] - 1.0).abs() < 1e-6,
            "vector was not restored to its batch index: {vector:?}"
        );
    }

    let requests = server.requests();
    assert_eq!(requests.len(), 3, "five texts with batch_size=2");
    let batches = [
        json!(["one", "two"]),
        json!(["three", "four"]),
        json!(["five"]),
    ];
    for (request, expected) in requests.iter().zip(batches) {
        assert_eq!(request.method(), "POST");
        assert_eq!(request.path(), "/v1/embeddings");
        assert!(request.has_body());
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {TEST_KEY_VALUE}").as_str())
        );
        assert_eq!(request.header("user-agent"), Some(USER_AGENT));
        assert!(request
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/json")));
        let body = request.body_json();
        let object = body.as_object().expect("a JSON request object");
        assert_eq!(object.len(), 2, "only model and input are sent: {body}");
        assert_eq!(
            body.get("model").and_then(Value::as_str),
            Some("embed-model")
        );
        assert_eq!(body.get("input"), Some(&expected));
    }
}

#[test]
fn openai_rejects_missing_duplicate_or_misplaced_indices() {
    let cases = [
        ("missing data", json!({})),
        ("empty data", json!({"data": []})),
        ("data not an array", json!({"data": "nope"})),
        (
            "count mismatch",
            json!({"data": [{"index": 0, "embedding": unit_vector(16, 0)}]}),
        ),
        (
            "duplicate index",
            json!({"data": [
                {"index": 0, "embedding": unit_vector(16, 0)},
                {"index": 0, "embedding": unit_vector(16, 0)}
            ]}),
        ),
        (
            "out-of-range index",
            json!({"data": [
                {"index": 0, "embedding": unit_vector(16, 0)},
                {"index": 2, "embedding": unit_vector(16, 1)}
            ]}),
        ),
        (
            "missing index",
            json!({"data": [
                {"index": 0, "embedding": unit_vector(16, 0)},
                {"embedding": unit_vector(16, 1)}
            ]}),
        ),
        (
            "text index",
            json!({"data": [
                {"index": 0, "embedding": unit_vector(16, 0)},
                {"index": "1", "embedding": unit_vector(16, 1)}
            ]}),
        ),
        (
            "non-object entry",
            json!({"data": [
                {"index": 0, "embedding": unit_vector(16, 0)},
                7
            ]}),
        ),
    ];
    for (label, payload) in cases {
        let transport = Arc::new(FakeTransport::new(vec![ok(payload)]));
        let provider = openai_with(&transport, openai_config("http://127.0.0.1:9/v1", 16));
        let error = provider
            .embed(&["a".to_owned(), "b".to_owned()])
            .expect_err(label);
        assert_eq!(error.code(), ErrorCode::EmbeddingProviderError, "{label}");
        assert_eq!(
            detail(&error, "provider"),
            &json!(OPENAI_COMPATIBLE_PROVIDER_ID),
            "{label}"
        );
    }
}

#[test]
fn openai_rejects_invalid_vectors_and_mismatched_dimensions() {
    let dimension_transport = Arc::new(FakeTransport::new(vec![ok(json!({
        "data": [{"index": 0, "embedding": unit_vector(3, 0)}]
    }))]));
    let provider = openai_with(
        &dimension_transport,
        openai_config("http://127.0.0.1:9/v1", 16),
    );
    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("wrong width must fail");
    assert_eq!(error.code(), ErrorCode::EmbeddingDimensionMismatch);
    assert_eq!(detail(&error, "expected"), &json!(16));
    assert_eq!(detail(&error, "actual"), &json!(3));

    let non_array = Arc::new(FakeTransport::new(vec![ok(json!({
        "data": [{"index": 0, "embedding": "not-a-vector"}]
    }))]));
    let provider = openai_with(&non_array, openai_config("http://127.0.0.1:9/v1", 16));
    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("non-array vector must fail");
    assert_eq!(error.code(), ErrorCode::EmbeddingProviderError);

    let empty = Arc::new(FakeTransport::new(vec![ok(json!({
        "data": [{"index": 0, "embedding": []}]
    }))]));
    let provider = openai_with(&empty, openai_config("http://127.0.0.1:9/v1", 16));
    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("empty vector must fail");
    assert_eq!(error.code(), ErrorCode::EmbeddingError);
    assert_eq!(detail(&error, "field"), &json!("vector"));

    let non_numeric = Arc::new(FakeTransport::new(vec![ok(json!({
        "data": [{"index": 0, "embedding": ["1.0", 0.0]}]
    }))]));
    let provider = openai_with(&non_numeric, openai_config("http://127.0.0.1:9/v1", 16));
    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("non-numeric vector must fail");
    assert_eq!(error.code(), ErrorCode::EmbeddingError);
    assert!(error.message().contains("must contain numbers"));
}

#[test]
fn openai_accepts_a_zero_vector_and_keeps_the_storage_blob_layout() {
    let zero = vec![0.0_f64; 16];
    let transport = Arc::new(FakeTransport::new(vec![ok(json!({
        "data": [{"index": 0, "embedding": zero}]
    }))]));
    let provider = openai_with(&transport, openai_config("http://127.0.0.1:9/v1", 16));

    let vector = provider
        .embed_query("search text")
        .expect("zero vectors normalise to zero");

    assert_eq!(vector, vec![0.0_f32; 16]);
    let blob = vector_to_blob(&vector);
    assert_eq!(blob.len(), 4 * 16);
    assert_eq!(
        blob_to_vector(&blob).expect("decode the storage blob"),
        vector
    );
}

#[test]
fn openai_wraps_transport_errors_and_keeps_the_safe_status() {
    let transport = Arc::new(FakeTransport::new(vec![Err(IwError::new(
        ErrorCode::ModelHttpError,
        "model endpoint returned HTTP 429: rate limited",
    )
    .with_detail("status", 429))]));
    let provider = openai_with(&transport, openai_config("http://127.0.0.1:9/v1", 16));

    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("a transport error must become a provider error");

    assert_eq!(error.code(), ErrorCode::EmbeddingProviderError);
    assert_eq!(
        error.message(),
        "model endpoint returned HTTP 429: rate limited"
    );
    assert_eq!(
        detail(&error, "provider"),
        &json!(OPENAI_COMPATIBLE_PROVIDER_ID)
    );
    assert_eq!(detail(&error, "status"), &json!(429));
}

#[test]
fn openai_error_responses_never_echo_a_key_or_a_local_path() {
    let _guard = EnvVarGuard::set(TEST_KEY_ENV, TEST_KEY_VALUE);
    let server = MockServer::new(vec![MockResponse::json(
        401,
        "{\"error\":\"api_key=sk-live-very-secret /home/alice/private.db\"}",
    )]);
    let config = openai_config(server.url("/v1"), 16).with_api_key_env(TEST_KEY_ENV);
    let transport: Arc<dyn HttpTransport> = Arc::new(ReqwestTransport::new().expect("transport"));
    let provider = OpenAICompatibleEmbedding::with_transport(config, transport).expect("provider");

    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("HTTP 401 must fail");

    assert_eq!(error.code(), ErrorCode::EmbeddingProviderError);
    assert_eq!(detail(&error, "status"), &json!(401));
    let rendered = rendered(&error);
    for secret in [
        "sk-live-very-secret",
        "alice",
        "private.db",
        TEST_KEY_VALUE,
        "/v1/embeddings",
    ] {
        assert!(
            !rendered.contains(secret),
            "the provider error must not echo {secret:?}: {rendered}"
        );
    }
    assert_eq!(
        detail(&error, "provider"),
        &json!(OPENAI_COMPATIBLE_PROVIDER_ID)
    );
}

#[test]
fn openai_reports_invalid_json_and_a_timeout_through_a_local_server() {
    let invalid = MockServer::new(vec![MockResponse::json(200, "not json")]);
    let transport: Arc<dyn HttpTransport> = Arc::new(ReqwestTransport::new().expect("transport"));
    let provider =
        OpenAICompatibleEmbedding::with_transport(openai_config(invalid.url("/v1"), 16), transport)
            .expect("provider");
    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("invalid JSON must fail");
    assert_eq!(error.code(), ErrorCode::EmbeddingProviderError);
    assert!(
        error.message().contains("invalid JSON"),
        "{}",
        error.message()
    );

    let delayed = MockServer::new(vec![
        MockResponse::json(200, "{}").with_header_delay(std::time::Duration::from_millis(1500))
    ]);
    let transport: Arc<dyn HttpTransport> = Arc::new(ReqwestTransport::new().expect("transport"));
    let provider = OpenAICompatibleEmbedding::with_transport(
        openai_config(delayed.url("/v1"), 16).with_timeout_seconds(1.0),
        transport,
    )
    .expect("provider");
    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("a slow server must time out");
    assert_eq!(error.code(), ErrorCode::EmbeddingProviderError);
    assert!(error.message().contains("timed out"), "{}", error.message());
}

#[test]
fn openai_rejects_a_response_over_the_byte_cap() {
    let oversized = vec![b'x'; MAX_HTTP_BODY_BYTES + 1];
    let server = MockServer::new(vec![MockResponse::bytes(
        200,
        vec![oversized],
        std::time::Duration::ZERO,
    )]);
    let transport: Arc<dyn HttpTransport> = Arc::new(ReqwestTransport::new().expect("transport"));
    let provider =
        OpenAICompatibleEmbedding::with_transport(openai_config(server.url("/v1"), 16), transport)
            .expect("provider");

    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("an oversized response must fail");

    assert_eq!(error.code(), ErrorCode::EmbeddingProviderError);
    assert!(error.message().contains("too large"), "{}", error.message());
}

// ---------------------------------------------------------------------------
// Ollama
// ---------------------------------------------------------------------------

#[test]
fn ollama_uses_the_python_defaults_and_needs_no_key() {
    let transport = Arc::new(FakeTransport::new(vec![ok(ollama_payload(1, 1024))]));
    let provider = ollama_with(&transport, RemoteEmbeddingConfig::ollama());

    assert_eq!(provider.provider_id(), OLLAMA_PROVIDER_ID);
    assert_eq!(provider.model(), DEFAULT_OLLAMA_EMBEDDING_MODEL);
    assert_eq!(provider.dimensions(), DEFAULT_OLLAMA_EMBEDDING_DIMENSIONS);
    assert!(provider.available());
    let vectors = provider
        .embed(&["alpha".to_owned()])
        .expect("embed one text");
    assert_eq!(vectors.len(), 1);
    assert_eq!(vectors[0].len(), 1024);
    assert_unit(&vectors[0]);

    let requests = transport.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url(), "http://127.0.0.1:11434/api/embed");
    assert_eq!(
        requests[0].timeout_seconds(),
        DEFAULT_REMOTE_EMBEDDING_TIMEOUT_SECONDS
    );
    assert!(
        requests[0].headers().is_empty(),
        "no key configured, no header"
    );
    let body = requests[0].body().expect("a JSON body");
    assert_eq!(body.get("model").and_then(Value::as_str), Some("bge-m3"));
    assert_eq!(body.get("input"), Some(&json!(["alpha"])));
}

#[test]
fn ollama_sends_batches_with_an_authorization_header_when_a_key_is_present() {
    let _guard = EnvVarGuard::set(TEST_KEY_ENV, TEST_KEY_VALUE);
    let server = MockServer::new(vec![
        MockResponse::json(200, ollama_payload(2, 16).to_string()),
        MockResponse::json(200, ollama_payload(1, 16).to_string()),
    ]);
    let config = ollama_config(server.url(""), 16)
        .with_api_key_env(TEST_KEY_ENV)
        .with_batch_size(2);
    let transport: Arc<dyn HttpTransport> = Arc::new(ReqwestTransport::new().expect("transport"));
    let provider = OllamaEmbedding::with_transport(config, transport).expect("provider");

    let vectors = provider
        .embed(&["alpha".to_owned(), "beta".to_owned(), "gamma".to_owned()])
        .expect("embed two batches");

    assert_eq!(vectors.len(), 3);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let batches = [json!(["alpha", "beta"]), json!(["gamma"])];
    for (request, expected) in requests.iter().zip(batches) {
        assert_eq!(request.method(), "POST");
        assert_eq!(request.path(), "/api/embed");
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {TEST_KEY_VALUE}").as_str())
        );
        let body = request.body_json();
        assert_eq!(body.get("model").and_then(Value::as_str), Some("bge-m3"));
        assert_eq!(body.get("input"), Some(&expected));
    }
}

#[test]
fn ollama_omits_authorization_when_the_key_is_not_configured() {
    let _guard = EnvVarGuard::remove(TEST_KEY_ENV);
    let transport = Arc::new(FakeTransport::new(vec![ok(ollama_payload(1, 16))]));
    let provider = ollama_with(&transport, ollama_config("http://127.0.0.1:9", 16));
    assert!(provider.available(), "Ollama is usable without a key");
    provider
        .embed(&["alpha".to_owned()])
        .expect("embed one text");
    let requests = transport.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].headers().is_empty());
}

#[test]
fn ollama_rejects_malformed_payloads_and_vectors() {
    let malformed = [
        ("missing", json!({})),
        ("empty", json!({"embeddings": []})),
        ("not an array", json!({"embeddings": "nope"})),
        (
            "count mismatch",
            json!({"embeddings": [unit_vector(16, 0)]}),
        ),
    ];
    for (label, payload) in malformed {
        let transport = Arc::new(FakeTransport::new(vec![ok(payload)]));
        let provider = ollama_with(&transport, ollama_config("http://127.0.0.1:9", 16));
        let error = provider
            .embed(&["a".to_owned(), "b".to_owned()])
            .expect_err(label);
        assert_eq!(error.code(), ErrorCode::EmbeddingProviderError, "{label}");
        assert_eq!(detail(&error, "provider"), &json!(OLLAMA_PROVIDER_ID));
    }

    let non_vector = Arc::new(FakeTransport::new(vec![ok(json!({
        "embeddings": ["not-a-vector"]
    }))]));
    let provider = ollama_with(&non_vector, ollama_config("http://127.0.0.1:9", 16));
    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("a non-array vector must fail");
    assert_eq!(error.code(), ErrorCode::EmbeddingError);

    let empty = Arc::new(FakeTransport::new(vec![ok(json!({"embeddings": [[]]}))]));
    let provider = ollama_with(&empty, ollama_config("http://127.0.0.1:9", 16));
    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("an empty vector must fail");
    assert_eq!(error.code(), ErrorCode::EmbeddingError);
    assert_eq!(detail(&error, "field"), &json!("vector"));

    let wrong_width = Arc::new(FakeTransport::new(vec![ok(json!({
        "embeddings": [unit_vector(2, 0)]
    }))]));
    let provider = ollama_with(&wrong_width, ollama_config("http://127.0.0.1:9", 16));
    let error = provider
        .embed(&["text".to_owned()])
        .expect_err("a wrong width must fail");
    assert_eq!(error.code(), ErrorCode::EmbeddingDimensionMismatch);
    assert_eq!(detail(&error, "expected"), &json!(16));
    assert_eq!(detail(&error, "actual"), &json!(2));
}

// ---------------------------------------------------------------------------
// Batch configuration, limits and builder
// ---------------------------------------------------------------------------

#[test]
fn the_default_batch_size_and_timeout_are_used_for_openai_requests() {
    let transport = Arc::new(FakeTransport::new(vec![
        ok(openai_payload(DEFAULT_EMBED_BATCH_SIZE, 16)),
        ok(openai_payload(1, 16)),
    ]));
    let provider = openai_with(&transport, openai_config("http://127.0.0.1:9/v1", 16));
    let texts: Vec<String> = (0..DEFAULT_EMBED_BATCH_SIZE + 1)
        .map(|index| format!("text-{index}"))
        .collect();

    let vectors = provider.embed(&texts).expect("embed default batches");

    assert_eq!(vectors.len(), texts.len());
    let requests = transport.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url(), "http://127.0.0.1:9/v1/embeddings");
    assert_eq!(
        requests[0].timeout_seconds(),
        DEFAULT_REMOTE_EMBEDDING_TIMEOUT_SECONDS
    );
    let first = requests[0].body().expect("body");
    assert_eq!(
        first.get("input").and_then(Value::as_array).map(Vec::len),
        Some(DEFAULT_EMBED_BATCH_SIZE)
    );
    let second = requests[1].body().expect("body");
    assert_eq!(
        second.get("input"),
        Some(&json!([format!("text-{DEFAULT_EMBED_BATCH_SIZE}")]))
    );
    assert!(requests[0].headers().is_empty());
}

#[test]
fn custom_batch_size_and_timeout_are_used() {
    let transport = Arc::new(FakeTransport::new(vec![
        ok(openai_payload(3, 16)),
        ok(openai_payload(3, 16)),
        ok(openai_payload(1, 16)),
    ]));
    let config = openai_config("http://127.0.0.1:9/v1", 16)
        .with_batch_size(3)
        .with_timeout_seconds(12.5);
    let provider = openai_with(&transport, config);
    let texts: Vec<String> = (0..7).map(|index| format!("text-{index}")).collect();

    provider.embed(&texts).expect("embed custom batches");

    let requests = transport.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests
        .iter()
        .all(|request| request.timeout_seconds() == 12.5));
    let lengths: Vec<usize> = requests
        .iter()
        .map(|request| {
            request
                .body()
                .and_then(|body| body.get("input"))
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        })
        .collect();
    assert_eq!(lengths, vec![3, 3, 1]);
}

#[test]
fn remote_configuration_validation_rejects_invalid_values() {
    let transport = Arc::new(FakeTransport::new(Vec::new()));
    let cases: Vec<(RemoteEmbeddingConfig, ErrorCode)> = vec![
        (
            RemoteEmbeddingConfig::ollama().with_batch_size(0),
            ErrorCode::InvalidRagSettings,
        ),
        (
            RemoteEmbeddingConfig::ollama().with_batch_size(MAX_EMBED_BATCH + 1),
            ErrorCode::InvalidRagSettings,
        ),
        (
            RemoteEmbeddingConfig::ollama().with_timeout_seconds(0.5),
            ErrorCode::InvalidRagSettings,
        ),
        (
            RemoteEmbeddingConfig::ollama().with_timeout_seconds(f64::NAN),
            ErrorCode::InvalidRagSettings,
        ),
        (
            RemoteEmbeddingConfig::ollama_with("ftp://example.test", "m", 16),
            ErrorCode::InvalidRagSettings,
        ),
        (
            RemoteEmbeddingConfig::ollama().with_api_key_env("bad name"),
            ErrorCode::InvalidRagSettings,
        ),
        (
            RemoteEmbeddingConfig::ollama_with("http://127.0.0.1:9", "m", 15),
            ErrorCode::InvalidEmbeddingDimensions,
        ),
    ];
    for (index, (config, expected)) in cases.into_iter().enumerate() {
        let injected: Arc<dyn HttpTransport> = transport.clone();
        let error = OllamaEmbedding::with_transport(config, injected)
            .err()
            .unwrap_or_else(|| panic!("configuration case {index} must be rejected"));
        assert_eq!(error.code(), expected, "configuration case {index}");
    }
}

#[test]
fn text_validation_matches_the_python_limits() {
    let transport = Arc::new(FakeTransport::new(Vec::new()));
    let provider = openai_with(&transport, openai_config("http://127.0.0.1:9/v1", 16));

    let empty = provider.embed(&[]).expect_err("empty batches must fail");
    assert_eq!(empty.code(), ErrorCode::EmbeddingError);
    assert!(empty.message().contains("must not be empty"));

    let too_many: Vec<String> = (0..MAX_EMBEDDING_TEXTS + 1)
        .map(|_index| "x".to_owned())
        .collect();
    let error = provider
        .embed(&too_many)
        .expect_err("oversized batches must fail");
    assert_eq!(error.code(), ErrorCode::EmbeddingError);
    assert_eq!(detail(&error, "maximum"), &json!(MAX_EMBEDDING_TEXTS));

    let oversized = "x".repeat(MAX_EMBEDDING_TEXT_CHARS + 1);
    let error = provider
        .embed(std::slice::from_ref(&oversized))
        .expect_err("oversized texts must fail");
    assert_eq!(error.code(), ErrorCode::EmbeddingError);
    assert_eq!(detail(&error, "field"), &json!("texts[0]"));
    assert_eq!(detail(&error, "maximum"), &json!(MAX_EMBEDDING_TEXT_CHARS));

    let error = provider
        .embed_query(&oversized)
        .expect_err("oversized queries must fail");
    assert_eq!(error.code(), ErrorCode::EmbeddingError);
    assert_eq!(detail(&error, "field"), &json!("query"));
    assert!(transport.requests().is_empty());
}

#[test]
fn provider_debug_is_log_safe() {
    let _guard = EnvVarGuard::set(TEST_KEY_ENV, TEST_KEY_VALUE);
    let transport = Arc::new(FakeTransport::new(Vec::new()));
    let config =
        openai_config("http://user:pass@127.0.0.1:9/v1", 16).with_api_key_env(TEST_KEY_ENV);
    let provider = openai_with(&transport, config);

    for rendered in [format!("{provider:?}"), format!("{:?}", provider.config())] {
        for secret in [TEST_KEY_VALUE, "Authorization", "127.0.0.1", "user:pass"] {
            assert!(
                !rendered.contains(secret),
                "Debug must not contain {secret:?}: {rendered}"
            );
        }
    }

    let path_model = openai_with(
        &transport,
        RemoteEmbeddingConfig::openai_compatible(
            "http://127.0.0.1:9/v1",
            r"C:\Users\Private\Models\ggml-secret.bin",
            16,
        ),
    );
    for rendered in [
        format!("{path_model:?}"),
        format!("{:?}", path_model.config()),
    ] {
        assert!(!rendered.contains("Private"), "{rendered}");
        assert!(!rendered.contains("ggml-secret"), "{rendered}");
        assert!(rendered.contains("<path>"), "{rendered}");
    }
}

// ---------------------------------------------------------------------------
// Builder
// ---------------------------------------------------------------------------

#[test]
fn build_embedding_provider_defaults_to_local_hashing() {
    let provider = build_embedding_provider(&EmbeddingSettings::default())
        .expect("build the default provider");
    assert_eq!(provider.provider_id(), "local_hashing");
    assert_eq!(provider.model(), "hashing-v2-384");
    assert_eq!(provider.dimensions(), 384);
    assert!(provider.available());
    assert_eq!(
        provider.embed_query("hello").expect("embed offline").len(),
        384
    );
}

#[test]
fn build_embedding_provider_builds_remote_providers_from_settings() {
    let _guard = EnvVarGuard::set(TEST_KEY_ENV, TEST_KEY_VALUE);
    let openai_settings = EmbeddingSettings::from_parts(
        EmbeddingProviderKind::OpenAiCompatible,
        "embed-model",
        16,
        "http://127.0.0.1:9/v1",
        TEST_KEY_ENV,
        12.5,
        EmbeddingDevice::Auto,
    )
    .expect("valid OpenAI embedding settings");
    let provider = build_embedding_provider(&openai_settings).expect("build the OpenAI provider");
    assert_eq!(provider.provider_id(), OPENAI_COMPATIBLE_PROVIDER_ID);
    assert_eq!(provider.model(), "embed-model");
    assert_eq!(provider.dimensions(), 16);
    assert!(provider.available());

    let transport = Arc::new(FakeTransport::new(vec![ok(openai_payload(1, 16))]));
    let injected: Arc<dyn HttpTransport> = transport.clone();
    let provider = build_embedding_provider_with_transport(&openai_settings, injected)
        .expect("injected build");
    provider
        .embed(&["only caller text".to_owned()])
        .expect("embed through the injected transport");
    let requests = transport.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].timeout_seconds(),
        12.5,
        "the settings timeout must be used"
    );

    let ollama_settings = EmbeddingSettings::from_parts(
        EmbeddingProviderKind::Ollama,
        "bge-m3",
        1024,
        "",
        "",
        30.0,
        EmbeddingDevice::Auto,
    )
    .expect("valid Ollama embedding settings");
    let provider = build_embedding_provider(&ollama_settings).expect("build the Ollama provider");
    assert_eq!(provider.provider_id(), OLLAMA_PROVIDER_ID);
    assert_eq!(provider.model(), "bge-m3");
    assert_eq!(provider.dimensions(), 1024);
    assert!(provider.available(), "Ollama needs no key");
}

#[test]
fn build_embedding_provider_from_name_rejects_unknown_and_redacts_paths() {
    let settings = EmbeddingSettings::default();
    let error = build_embedding_provider_from_name("nope", &settings)
        .err()
        .expect("unknown provider must fail");
    assert_eq!(error.code(), ErrorCode::InvalidRagSettings);
    assert_eq!(detail(&error, "provider"), &json!("nope"));

    let error = build_embedding_provider_from_name("C:\\Users\\Alice\\provider", &settings)
        .err()
        .expect("a path-shaped provider must fail");
    assert_eq!(error.code(), ErrorCode::InvalidRagSettings);
    assert_eq!(detail(&error, "provider"), &json!("<path>"));
    assert!(!rendered(&error).contains("Alice"));

    let local = build_embedding_provider_from_name("local_hashing", &settings)
        .expect("the wire name of the default provider is known");
    assert_eq!(local.provider_id(), "local_hashing");
}

#[test]
fn build_embedding_provider_never_contacts_a_remote_endpoint_for_local_hashing() {
    let settings = EmbeddingSettings::from_parts(
        EmbeddingProviderKind::LocalHashing,
        "hashing-v2",
        64,
        "",
        "",
        30.0,
        EmbeddingDevice::Cpu,
    )
    .expect("valid local settings");
    let provider = build_embedding_provider(&settings).expect("build local");
    assert_eq!(provider.dimensions(), 64);
    assert_eq!(provider.model(), "hashing-v2-64");
    assert_eq!(provider.embed_query("hello").expect("embed").len(), 64);
}
