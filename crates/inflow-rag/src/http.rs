//! Replaceable synchronous JSON/streaming HTTP transport for model providers.
//!
//! Model providers are optional: the offline core must never open a socket
//! unless a remote provider is configured and invoked. This module is the one
//! place that performs HTTP, so provider adapters, tests and future batches all
//! share the same request limits and error mapping:
//!
//! * one [`HttpTransport`] trait with GET JSON, POST JSON and line-streaming
//!   POST; [`ReqwestTransport`] is the production implementation and tests can
//!   inject a fake transport instead of opening sockets;
//! * every request carries an explicit timeout and the fixed
//!   [`USER_AGENT`] `inflow/0.1 (desktop agent)`;
//! * JSON bodies are capped at [`MAX_HTTP_BODY_BYTES`], streams at
//!   [`MAX_STREAM_BYTES`] and one stream line at [`MAX_STREAM_LINE_CHARS`];
//! * failures become stable [`ErrorCode`]s (`model_http_error`, and
//!   `llm_cancelled` for cancellation) with a bounded, redacted reason. Headers,
//!   bodies and the request URL never appear in a [`fmt::Debug`] rendering or
//!   an error message, and an error body prefix is passed through
//!   [`inflow_domain::redact_sensitive`] before it is kept.
//!
//! The production client installs the Rustls `ring` crypto provider exactly
//! once, before the first `reqwest::blocking` client is built. Installing a
//! provider another crate already installed returns an error; that is not a
//! failure, so the result is intentionally ignored. [`std::sync::Once`] makes
//! repeated and concurrent construction safe.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{BufRead, BufReader, Read};
use std::sync::Once;
use std::time::Duration;

use inflow_domain::error::{ErrorCode, IwError, Result};
pub use inflow_domain::limits::{
    MAX_DISCOVERED_MODELS, MAX_HTTP_BODY_BYTES, MAX_STREAM_BYTES, MAX_STREAM_LINE_CHARS,
};
use inflow_domain::models::JsonMap;
use inflow_domain::redact_sensitive;
use serde_json::Value;

/// User-Agent sent on every request.
///
/// Some provider gateways (OpenCode/Cloudflare in particular) reject generic
/// library signatures, so the desktop client identifies itself honestly.
pub const USER_AGENT: &str = "inflow/0.1 (desktop agent)";

/// Maximum number of characters kept from one non-2xx response body.
pub const SAFE_ERROR_BODY_CHARS: usize = 300;

/// Default timeout for one model-discovery request.
pub const MODEL_DISCOVERY_TIMEOUT_SECONDS: f64 = 20.0;

/// Default timeout for one provider connection probe.
pub const CONNECTION_PROBE_TIMEOUT_SECONDS: f64 = 45.0;

/// Requests use GET; stream requests use POST.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HttpMethod {
    Get,
    Post,
}

impl HttpMethod {
    fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// One unified transport request: URL, headers, timeout and optional JSON body.
///
/// Construct it with [`HttpRequest::get`] or [`HttpRequest::post`], then attach
/// headers with [`HttpRequest::with_header`]. The `Debug` implementation is
/// deliberately structural only: it never prints the URL, headers or body,
/// because the caller may put a credential in a header and local paths or
/// user text in the body.
#[derive(Clone, PartialEq)]
pub struct HttpRequest {
    method: HttpMethod,
    url: String,
    headers: BTreeMap<String, String>,
    timeout_seconds: f64,
    body: Option<Value>,
}

impl HttpRequest {
    /// Build a GET request with an explicit timeout in seconds.
    #[must_use]
    pub fn get(url: impl Into<String>, timeout_seconds: f64) -> Self {
        Self {
            method: HttpMethod::Get,
            url: url.into(),
            headers: BTreeMap::new(),
            timeout_seconds,
            body: None,
        }
    }

    /// Build a POST request that serialises `body` as JSON.
    #[must_use]
    pub fn post(url: impl Into<String>, body: Value, timeout_seconds: f64) -> Self {
        Self {
            method: HttpMethod::Post,
            url: url.into(),
            headers: BTreeMap::new(),
            timeout_seconds,
            body: Some(body),
        }
    }

    /// Attach or replace one request header.
    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }

    /// The request URL (never included in `Debug` or errors).
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The request headers mapped by name.
    #[must_use]
    pub fn headers(&self) -> &BTreeMap<String, String> {
        &self.headers
    }

    /// The explicit request timeout in seconds.
    #[must_use]
    pub fn timeout_seconds(&self) -> f64 {
        self.timeout_seconds
    }

    /// The JSON body, if the request has one.
    #[must_use]
    pub fn body(&self) -> Option<&Value> {
        self.body.as_ref()
    }

    /// Validate the URL scheme and timeout before any socket is opened.
    ///
    /// # Errors
    ///
    /// `model_http_error` for an empty/non-http(s) URL or a non-positive,
    /// non-finite timeout.
    pub fn validate(&self) -> Result<()> {
        let url = self.url.trim();
        if url.is_empty() {
            return Err(model_http_error("model endpoint URL is empty"));
        }
        let lowered = url.to_ascii_lowercase();
        if !lowered.starts_with("http://") && !lowered.starts_with("https://") {
            return Err(model_http_error(
                "model endpoint URL must start with http:// or https://",
            ));
        }
        if !self.timeout_seconds.is_finite() || self.timeout_seconds <= 0.0 {
            return Err(model_http_error("model endpoint timeout must be positive"));
        }
        Ok(())
    }

    fn is_get(&self) -> bool {
        self.method == HttpMethod::Get
    }
}

impl fmt::Debug for HttpRequest {
    /// Log-safe summary: no URL, header names/values or body contents.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HttpRequest")
            .field("method", &self.method.as_str())
            .field("url_chars", &self.url.chars().count())
            .field("header_count", &self.headers.len())
            .field("has_body", &self.body.is_some())
            .field("timeout_seconds", &self.timeout_seconds)
            .finish()
    }
}

/// The one replaceable HTTP boundary used by every remote provider.
///
/// Implementations are synchronous and thread-safe. Only the three transport
/// operations are exposed; provider adapters never build request libraries
/// themselves, which is what lets the whole test suite run against a loopback
/// server or an in-memory fake.
pub trait HttpTransport: Send + Sync {
    /// Execute a GET and decode one JSON object.
    ///
    /// # Errors
    ///
    /// `model_http_error` for transport, HTTP-status, size or JSON failures.
    fn get_json(&self, request: &HttpRequest) -> Result<JsonMap>;

    /// Execute a POST with a JSON body and decode one JSON object.
    ///
    /// # Errors
    ///
    /// `model_http_error` for transport, HTTP-status, size or JSON failures.
    fn post_json(&self, request: &HttpRequest) -> Result<JsonMap>;

    /// Execute a POST and deliver response lines to `on_line` as they arrive.
    ///
    /// The callback keeps every line already delivered. Cancellation is checked
    /// before opening the request and before every read; a set flag ends the
    /// stream with `llm_cancelled`.
    ///
    /// # Errors
    ///
    /// `model_http_error` for transport/status/size failures and `llm_cancelled`
    /// when `cancel` is set.
    fn post_stream(
        &self,
        request: &HttpRequest,
        on_line: &mut dyn FnMut(&str),
        cancel: &dyn Fn() -> bool,
    ) -> Result<()>;
}

/// Installs the Rustls `ring` provider before the first client exists.
///
/// `install_default` fails when a provider is already installed (for example by
/// another crate or a second call); that is a normal, safe outcome. `Once`
/// still guarantees at most one install attempt and makes construction safe
/// across threads.
fn install_crypto_provider() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Production [`HttpTransport`] backed by `reqwest::blocking`.
///
/// The client is created only when a remote provider is configured; the offline
/// default never constructs one. Request timeouts are set per request.
pub struct ReqwestTransport {
    client: reqwest::blocking::Client,
}

impl ReqwestTransport {
    /// Install the crypto provider and build a blocking client with the fixed
    /// [`USER_AGENT`].
    ///
    /// # Errors
    ///
    /// `model_http_error` when the client cannot be built.
    pub fn new() -> Result<Self> {
        install_crypto_provider();
        let client = reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| model_http_error("model endpoint client could not be created"))?;
        Ok(Self { client })
    }

    /// Send one request and reject non-2xx statuses with a scrubbed reason.
    fn execute(&self, request: &HttpRequest) -> Result<reqwest::blocking::Response> {
        request.validate()?;
        let timeout = Duration::try_from_secs_f64(request.timeout_seconds)
            .map_err(|_| model_http_error("model endpoint timeout is invalid"))?;
        let mut builder = match request.method {
            HttpMethod::Get => self.client.get(request.url.trim()),
            HttpMethod::Post => self.client.post(request.url.trim()),
        }
        .timeout(timeout);
        if request.method == HttpMethod::Get {
            builder = builder.header(reqwest::header::ACCEPT, "application/json");
        }
        for (name, value) in &request.headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        let response = builder.send().map_err(|error| request_error(&error))?;
        let status = response.status();
        if !status.is_success() {
            let reason = scrubbed_error_body(response);
            return Err(http_status_error(status.as_u16(), &reason));
        }
        Ok(response)
    }
}

impl HttpTransport for ReqwestTransport {
    fn get_json(&self, request: &HttpRequest) -> Result<JsonMap> {
        if !request.is_get() || request.body.is_some() {
            return Err(model_http_error(
                "model endpoint JSON GET request is malformed",
            ));
        }
        let response = self.execute(request)?;
        read_json_object(response)
    }

    fn post_json(&self, request: &HttpRequest) -> Result<JsonMap> {
        if request.is_get() || request.body.is_none() {
            return Err(model_http_error(
                "model endpoint JSON POST request is malformed",
            ));
        }
        let response = self.execute(request)?;
        read_json_object(response)
    }

    fn post_stream(
        &self,
        request: &HttpRequest,
        on_line: &mut dyn FnMut(&str),
        cancel: &dyn Fn() -> bool,
    ) -> Result<()> {
        if request.is_get() || request.body.is_none() {
            return Err(model_http_error(
                "model endpoint stream request is malformed",
            ));
        }
        if cancel() {
            return Err(cancelled_error());
        }
        let response = self.execute(request)?;
        read_stream(response, on_line, cancel)
    }
}

/// Read at most [`MAX_HTTP_BODY_BYTES`] of a successful response and decode one
/// JSON object.
fn read_json_object(response: reqwest::blocking::Response) -> Result<JsonMap> {
    let mut bytes = Vec::new();
    response
        .take((MAX_HTTP_BODY_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| body_read_error(&error))?;
    if bytes.len() > MAX_HTTP_BODY_BYTES {
        return Err(model_http_error("model endpoint response is too large"));
    }
    let decoded: Value = serde_json::from_slice(&bytes)
        .map_err(|_| model_http_error("model endpoint returned invalid JSON"))?;
    match decoded {
        Value::Object(map) => Ok(map),
        _ => Err(model_http_error("model endpoint returned unexpected JSON")),
    }
}

/// Read one simple-error response body prefix for a redacted diagnostic.
fn scrubbed_error_body(response: reqwest::blocking::Response) -> String {
    let mut bytes = Vec::new();
    let limit = u64::try_from(SAFE_ERROR_BODY_CHARS).unwrap_or(u64::MAX);
    let _ = response.take(limit).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Stream a response line by line, enforcing the byte and line caps.
///
/// Reads happen incrementally through a bounded [`BufReader`]; the body is
/// never buffered as a whole. The cancellation flag is checked before opening
/// the stream (in the caller) and before every `fill_buf` read.
fn read_stream(
    response: reqwest::blocking::Response,
    on_line: &mut dyn FnMut(&str),
    cancel: &dyn Fn() -> bool,
) -> Result<()> {
    let mut reader = BufReader::with_capacity(8 * 1024, response);
    let mut line: Vec<u8> = Vec::new();
    let mut line_chars: usize = 0;
    let mut total_bytes: usize = 0;
    loop {
        if cancel() {
            return Err(cancelled_error());
        }
        let available = reader
            .fill_buf()
            .map_err(|error| stream_read_error(&error))?;
        if available.is_empty() {
            if !line.is_empty() {
                deliver_line(&line, on_line);
            }
            return Ok(());
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let payload_end = newline.unwrap_or(available.len());
        let consumed = payload_end + usize::from(newline.is_some());
        total_bytes = total_bytes
            .checked_add(consumed)
            .ok_or_else(|| model_http_error("model endpoint response is too large"))?;
        if total_bytes > MAX_STREAM_BYTES {
            return Err(model_http_error("model endpoint response is too large"));
        }
        for byte in &available[..payload_end] {
            // UTF-8 continuation bytes never start a scalar value, so counting
            // the other bytes matches `str::chars().count()` for valid text and
            // still bounds invalid/defensive input.
            if byte & 0xC0 != 0x80 {
                line_chars += 1;
                if line_chars > MAX_STREAM_LINE_CHARS {
                    return Err(model_http_error(
                        "model endpoint response line is too large",
                    ));
                }
            }
        }
        line.extend_from_slice(&available[..payload_end]);
        reader.consume(consumed);
        if newline.is_some() {
            deliver_line(&line, on_line);
            line.clear();
            line_chars = 0;
        }
    }
}

/// Normalise and hand one complete line to the caller callback.
fn deliver_line(line: &[u8], on_line: &mut dyn FnMut(&str)) {
    let decoded = String::from_utf8_lossy(line);
    // Python's reader strips the physical CRLF terminator; a line is delivered
    // without it even when it arrived with only a lone CR.
    on_line(decoded.trim_end_matches(['\r', '\n']));
}

/// Map a `reqwest` send failure without echoing the URL or headers.
fn request_error(error: &reqwest::Error) -> IwError {
    let (message, reason) = if error.is_timeout() {
        ("model endpoint timed out", "timeout")
    } else if error.is_connect() {
        ("model endpoint is unreachable", "connection")
    } else if error.is_body() || error.is_decode() {
        ("model endpoint request failed", "body")
    } else {
        ("model endpoint request failed", "request")
    };
    IwError::new(ErrorCode::ModelHttpError, message).with_detail("reason", reason)
}

/// Map an I/O failure while reading a response body to a stable transport error.
fn stream_read_error(error: &std::io::Error) -> IwError {
    let (message, reason) = if error.kind() == std::io::ErrorKind::TimedOut {
        ("model endpoint timed out", "timeout")
    } else {
        ("model endpoint stream failed", "io")
    };
    IwError::new(ErrorCode::ModelHttpError, message).with_detail("reason", reason)
}

/// Map an I/O failure while reading a JSON response body.
fn body_read_error(error: &std::io::Error) -> IwError {
    let (message, reason) = if error.kind() == std::io::ErrorKind::TimedOut {
        ("model endpoint timed out", "timeout")
    } else {
        ("model endpoint request failed", "io")
    };
    IwError::new(ErrorCode::ModelHttpError, message).with_detail("reason", reason)
}

/// Build the non-2xx transport error with a bounded, redacted body prefix.
fn http_status_error(status: u16, raw_reason: &str) -> IwError {
    let reason = scrub_reason(raw_reason);
    let message = if reason.is_empty() {
        format!("model endpoint returned HTTP {status}")
    } else {
        format!("model endpoint returned HTTP {status}: {reason}")
    };
    IwError::new(ErrorCode::ModelHttpError, message).with_detail("status", status)
}

/// Redact diagnostics and drop any URL authority that carries credentials.
fn scrub_reason(raw: &str) -> String {
    let redacted = redact_sensitive(raw, SAFE_ERROR_BODY_CHARS);
    if redacted.split_whitespace().any(|token| {
        token.contains("://")
            && token
                .split_once("://")
                .is_some_and(|(_scheme, rest)| rest.contains('@'))
    }) {
        return "<url>".to_owned();
    }
    redacted
}

fn model_http_error(message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::ModelHttpError, message)
}

fn cancelled_error() -> IwError {
    IwError::new(ErrorCode::LlmCancelled, "model request cancelled")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_summary_omits_url_headers_and_body() {
        let request = HttpRequest::post(
            "http://127.0.0.1:9/v1/private?token=abc",
            serde_json::json!({"input": ["caller text"]}),
            12.5,
        )
        .with_header("Authorization", "Bearer top-secret");
        let rendered = format!("{request:?}");
        for secret in [
            "top-secret",
            "caller text",
            "127.0.0.1",
            "token",
            "/v1/private",
        ] {
            assert!(
                !rendered.contains(secret),
                "Debug must not contain {secret:?}: {rendered}"
            );
        }
    }

    #[test]
    fn request_validation_rejects_unsafe_requests() {
        let empty = HttpRequest::get("   ", 10.0)
            .validate()
            .expect_err("empty URL");
        assert_eq!(empty.code(), ErrorCode::ModelHttpError);
        let scheme = HttpRequest::get("file:///C:/private/scan.png", 10.0)
            .validate()
            .expect_err("non-http scheme");
        assert_eq!(scheme.code(), ErrorCode::ModelHttpError);
        for timeout in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let error = HttpRequest::get("http://127.0.0.1:9/v1", timeout)
                .validate()
                .expect_err("invalid timeout");
            assert_eq!(error.code(), ErrorCode::ModelHttpError);
        }
    }

    #[test]
    fn scrubbed_reasons_drop_paths_credentials_and_url_authorities() {
        assert_eq!(scrub_reason("C:\\private\\scan.png"), "<path>");
        assert_eq!(scrub_reason("Authorization: Bearer sk-live"), "<secret>");
        let credentials = scrub_reason("see https://user:pass@example.test/v1 now");
        assert!(
            credentials == "<path>" || credentials == "<url>",
            "URL credentials must be replaced by a fixed placeholder: {credentials}"
        );
        assert!(!credentials.contains("user:pass"));
        assert_eq!(scrub_reason("upstream unavailable"), "upstream unavailable");
    }
}
