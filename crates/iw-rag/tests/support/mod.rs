//! Scripted loopback HTTP server shared by the transport and remote-embedding
//! integration tests.
//!
//! The server listens only on `127.0.0.1`, answers one request per connection
//! (it always sends `Connection: close`) and records the exact request line,
//! headers and body so tests can assert method/path/batch/credential shape. A
//! response is scripted ahead of time; the response body is written in chunks so
//! a test can exercise streaming, cancellation, timeouts and byte caps without
//! ever touching a real network endpoint.
//!
//! Every helper here is used by both `tests/http.rs` and
//! `tests/remote_embeddings.rs`; keeping that true avoids dead-code warnings in
//! either test binary without lint suppressions.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::Value;

/// One scripted HTTP response.
pub struct MockResponse {
    status: u16,
    chunks: Vec<Vec<u8>>,
    header_delay: Duration,
    chunk_delay: Duration,
}

impl MockResponse {
    /// A `200`-style JSON response written as one chunk.
    pub fn json(status: u16, body: impl Into<String>) -> Self {
        Self::bytes(
            status,
            vec![body.into().into_bytes()],
            Duration::from_millis(0),
        )
    }

    /// An arbitrary response body split into `chunks`, with a pause after each
    /// chunk (`Duration::ZERO` writes them back to back).
    pub fn bytes(status: u16, chunks: Vec<Vec<u8>>, chunk_delay: Duration) -> Self {
        Self {
            status,
            chunks,
            header_delay: Duration::ZERO,
            chunk_delay,
        }
    }

    /// Delay the status line and headers, useful for timeout tests.
    #[must_use]
    pub fn with_header_delay(mut self, delay: Duration) -> Self {
        self.header_delay = delay;
        self
    }
}

/// One request as received by [`MockServer`].
#[derive(Clone)]
pub struct RecordedRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RecordedRequest {
    /// HTTP method exactly as sent (`GET`/`POST`).
    #[must_use]
    pub fn method(&self) -> &str {
        &self.method
    }

    /// Request target exactly as sent (path plus optional query).
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// One header value looked up case-insensitively.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        let lowered = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(header_name, _value)| *header_name == lowered)
            .map(|(_name, value)| value.as_str())
    }

    /// Whether the request carried any body bytes.
    #[must_use]
    pub fn has_body(&self) -> bool {
        !self.body.is_empty()
    }

    /// The request body decoded as JSON (tests only script JSON bodies).
    #[must_use]
    pub fn body_json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("the recorded request body is JSON")
    }
}

/// A loopback server that replays one scripted [`MockResponse`] per connection.
pub struct MockServer {
    address: SocketAddr,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockServer {
    /// Bind a loopback port and start the accepting thread.
    pub fn new(responses: Vec<MockResponse>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind a loopback listener");
        let address = listener.local_addr().expect("loopback address");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let requests: Arc<Mutex<Vec<RecordedRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let responses: Arc<Mutex<VecDeque<MockResponse>>> =
            Arc::new(Mutex::new(VecDeque::from(responses)));
        let shutdown = Arc::new(AtomicBool::new(false));
        let handle = thread::spawn({
            let requests = Arc::clone(&requests);
            let responses = Arc::clone(&responses);
            let shutdown = Arc::clone(&shutdown);
            move || {
                while !shutdown.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _address)) => {
                            // One connection per request; a write failure means
                            // the client already gave up, which is a normal
                            // outcome for timeout/cancellation tests.
                            let _ = serve(stream, &responses, &requests);
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
            }
        });
        Self {
            address,
            requests,
            shutdown,
            handle: Some(handle),
        }
    }

    /// Absolute loopback URL for `path`.
    #[must_use]
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    /// A snapshot of every request received so far.
    #[must_use]
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .expect("request log lock")
            .iter()
            .cloned()
            .collect()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve(
    mut stream: TcpStream,
    responses: &Mutex<VecDeque<MockResponse>>,
    requests: &Mutex<Vec<RecordedRequest>>,
) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let Some(request) = read_request(&mut stream)? else {
        return Ok(());
    };
    let response = {
        let mut queue = responses.lock().expect("response queue lock");
        queue
            .pop_front()
            .unwrap_or_else(|| MockResponse::json(500, "{\"error\":\"no scripted response\"}"))
    };
    requests.lock().expect("request log lock").push(request);
    if !response.header_delay.is_zero() {
        thread::sleep(response.header_delay);
    }
    let body_len: usize = response.chunks.iter().map(Vec::len).sum();
    write!(
        stream,
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n",
        response.status,
        reason_phrase(response.status)
    )?;
    stream.flush()?;
    for chunk in &response.chunks {
        stream.write_all(chunk)?;
        stream.flush()?;
        if !response.chunk_delay.is_zero() {
            thread::sleep(response.chunk_delay);
        }
    }
    Ok(())
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Response",
    }
}

fn read_request(stream: &mut TcpStream) -> io::Result<Option<RecordedRequest>> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        if let Some(position) = find_header_end(&buffer) {
            break position;
        }
        if buffer.len() > 64 * 1024 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "request headers are too large",
            ));
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                if buffer.is_empty() {
                    return Ok(None);
                }
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "request headers are incomplete",
                ));
            }
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    };

    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "request line is missing"))?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "request method is missing"))?
        .to_owned();
    let path = parts
        .next()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "request path is missing"))?
        .to_owned();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length: usize = 0;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_owned();
        if name == "content-length" {
            content_length = value.parse().unwrap_or(0);
        }
        headers.push((name, value));
    }

    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "request body is incomplete",
                ))
            }
            Ok(read) => body.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    body.truncate(content_length);
    Ok(Some(RecordedRequest {
        method,
        path,
        headers,
        body,
    }))
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}
