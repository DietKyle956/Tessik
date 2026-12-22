//! Loopback `auth: none` OpenAI-compatible stub provider for the opt-in
//! pinned-binary contract probe.
//!
//! The stub binds only `127.0.0.1:0`, requires no credentials, records minimal
//! request facts (model id, streaming flag, Authorization presence, steering
//! message presence), and holds the first streaming response open after an
//! initial delta so the probe can send a mid-turn RPC `steer` before the
//! provider stream finishes.

use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const IO_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_WAKE_TIMEOUT: Duration = Duration::from_millis(100);
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const CHAT_COMPLETIONS_PATH: &str = "/v1/chat/completions";
const CHAT_COMPLETIONS_ALT_PATH: &str = "/chat/completions";

/// Typed loopback stub provider failure with sanitized `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StubProviderError {
    /// Binding or reading the loopback listener address failed.
    Bind { kind: ErrorKind },
    /// Spawning a stub worker thread failed.
    Thread { kind: ErrorKind },
    /// Waiting for a required number of stub requests timed out.
    RequestTimeout,
    /// The stub was stopped before the wait completed.
    Stopped,
}

impl fmt::Display for StubProviderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bind { kind } => write!(formatter, "loopback stub bind failed: {kind:?}"),
            Self::Thread { kind } => write!(formatter, "loopback stub thread failed: {kind:?}"),
            Self::RequestTimeout => formatter.write_str("loopback stub request wait timed out"),
            Self::Stopped => formatter.write_str("loopback stub stopped"),
        }
    }
}

impl std::error::Error for StubProviderError {}

/// Minimal recorded request facts from one loopback stub exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StubRequest {
    /// Request path received from the client.
    pub path: String,
    /// Requested model id when the JSON body carried one.
    pub model: Option<String>,
    /// Whether the JSON body requested streaming.
    pub stream_requested: bool,
    /// Whether the client sent an Authorization header.
    pub authorization_present: bool,
    /// Whether any message carried `"steering": true`.
    pub has_steering_message: bool,
}

struct StubInner {
    requests: Vec<StubRequest>,
    released: bool,
    stopping: bool,
}

struct StubShared {
    inner: Mutex<StubInner>,
    condvar: Condvar,
}

impl StubShared {
    fn lock(&self) -> std::sync::MutexGuard<'_, StubInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn is_stopping(&self) -> bool {
        self.lock().stopping
    }

    fn wait_for_release(&self) {
        let mut inner = self.lock();
        while !inner.released && !inner.stopping {
            inner = self
                .condvar
                .wait(inner)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// Loopback `auth: none` OpenAI-compatible SSE stub provider.
pub struct LoopbackStubProvider {
    shared: Arc<StubShared>,
    addr: SocketAddr,
    accept_thread: Option<JoinHandle<()>>,
    connection_threads: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl LoopbackStubProvider {
    /// Bind a fresh loopback listener on `127.0.0.1:0` and start accepting.
    pub fn start() -> Result<Self, StubProviderError> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|error| StubProviderError::Bind { kind: error.kind() })?;
        let addr = listener
            .local_addr()
            .map_err(|error| StubProviderError::Bind { kind: error.kind() })?;
        let shared = Arc::new(StubShared {
            inner: Mutex::new(StubInner {
                requests: Vec::new(),
                released: false,
                stopping: false,
            }),
            condvar: Condvar::new(),
        });
        let connection_threads = Arc::new(Mutex::new(Vec::new()));
        let accept_shared = Arc::clone(&shared);
        let accept_threads = Arc::clone(&connection_threads);
        let accept_thread = thread::Builder::new()
            .name("omp-contract-stub-accept".to_string())
            .spawn(move || accept_loop(listener, accept_shared, accept_threads))
            .map_err(|error| StubProviderError::Thread { kind: error.kind() })?;
        Ok(Self {
            shared,
            addr,
            accept_thread: Some(accept_thread),
            connection_threads,
        })
    }

    /// Bound loopback socket address.
    pub const fn bind_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Loopback root URL without a path suffix.
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Loopback OpenAI-compatible `/v1` base URL.
    pub fn v1_base_url(&self) -> String {
        format!("{}/v1", self.base_url())
    }

    /// Release the held first provider stream so it can finish.
    pub fn release_first_stream(&self) {
        self.shared.lock().released = true;
        self.shared.condvar.notify_all();
    }

    /// Snapshot of requests recorded so far.
    pub fn requests(&self) -> Vec<StubRequest> {
        self.shared.lock().requests.clone()
    }

    /// Wait until at least `count` requests have been recorded or `timeout`
    /// elapses.
    pub fn wait_for_requests(
        &self,
        count: usize,
        timeout: Duration,
    ) -> Result<Vec<StubRequest>, StubProviderError> {
        let deadline = Instant::now().checked_add(timeout);
        let mut inner = self.shared.lock();
        loop {
            if inner.requests.len() >= count {
                return Ok(inner.requests.clone());
            }
            if inner.stopping {
                return Err(StubProviderError::Stopped);
            }
            let remaining = match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(StubProviderError::RequestTimeout);
                    }
                    deadline.saturating_duration_since(now)
                }
                None => timeout,
            };
            let (guard, _) = self
                .shared
                .condvar
                .wait_timeout(inner, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inner = guard;
        }
    }

    /// Stop accepting, release any held stream, and join stub worker threads.
    pub fn stop(&mut self) -> Result<(), StubProviderError> {
        {
            let mut inner = self.shared.lock();
            inner.stopping = true;
            inner.released = true;
        }
        self.shared.condvar.notify_all();
        let mut failed = false;
        if let Some(handle) = self.accept_thread.take() {
            let _ = TcpStream::connect_timeout(&self.addr, STOP_WAKE_TIMEOUT);
            if handle.join().is_err() {
                failed = true;
            }
        }
        let handles = {
            let mut guard = self
                .connection_threads
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        for handle in handles {
            if handle.join().is_err() {
                failed = true;
            }
        }
        if failed {
            Err(StubProviderError::Stopped)
        } else {
            Ok(())
        }
    }
}

impl Drop for LoopbackStubProvider {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn accept_loop(
    listener: TcpListener,
    shared: Arc<StubShared>,
    connection_threads: Arc<Mutex<Vec<JoinHandle<()>>>>,
) {
    loop {
        let (stream, _) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => {
                if shared.is_stopping() {
                    return;
                }
                continue;
            }
        };
        if shared.is_stopping() {
            drop(stream);
            return;
        }
        let connection_shared = Arc::clone(&shared);
        let handle = match thread::Builder::new()
            .name("omp-contract-stub-conn".to_string())
            .spawn(move || handle_connection(stream, connection_shared))
        {
            Ok(handle) => handle,
            Err(_) => {
                if shared.is_stopping() {
                    return;
                }
                continue;
            }
        };
        connection_threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(handle);
    }
}

struct RawHttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn handle_connection(mut stream: TcpStream, shared: Arc<StubShared>) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let raw = match read_http_request(&mut stream) {
        Ok(request) => request,
        Err(_) => return,
    };
    if raw.method != "POST"
        || (raw.path != CHAT_COMPLETIONS_PATH && raw.path != CHAT_COMPLETIONS_ALT_PATH)
    {
        let _ = write_simple_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"not found",
        );
        return;
    }
    let body: Value = match serde_json::from_slice(&raw.body) {
        Ok(value) => value,
        Err(_) => {
            let _ = write_simple_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"invalid json",
            );
            return;
        }
    };
    let authorization_present = raw
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("authorization"));
    let model = body.get("model").and_then(Value::as_str).map(str::to_owned);
    let stream_requested = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let has_steering_message =
        body.get("messages")
            .and_then(Value::as_array)
            .is_some_and(|messages| {
                messages
                    .iter()
                    .any(|message| message.get("steering").and_then(Value::as_bool) == Some(true))
            });
    let request = StubRequest {
        path: raw.path,
        model: model.clone(),
        stream_requested,
        authorization_present,
        has_steering_message,
    };
    let hold = {
        let mut inner = shared.lock();
        let first = inner.requests.is_empty();
        inner.requests.push(request);
        shared.condvar.notify_all();
        first && !inner.released
    };
    if write_sse_headers(&mut stream).is_err() {
        return;
    }
    let initial = sse_content_delta(model.as_deref(), "ok");
    if write_chunk(&mut stream, &initial).is_err() {
        return;
    }
    if hold {
        shared.wait_for_release();
        if shared.is_stopping() {
            return;
        }
    }
    for chunk in [
        sse_finish_chunk(model.as_deref()),
        sse_usage_chunk(model.as_deref()),
        "data: [DONE]\n\n".to_string(),
    ] {
        if write_chunk(&mut stream, &chunk).is_err() {
            return;
        }
    }
    let _ = write_final_chunk(&mut stream);
}

fn read_http_request(stream: &mut TcpStream) -> io::Result<RawHttpRequest> {
    let mut header_bytes = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        if header_bytes.len() >= MAX_HEADER_BYTES {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "request headers too large",
            ));
        }
        match stream.read(&mut byte) {
            Ok(0) => {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "request ended before headers",
                ));
            }
            Ok(_) => {
                header_bytes.push(byte[0]);
                if header_bytes.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    let header_text = std::str::from_utf8(&header_bytes[..header_bytes.len() - 4])
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "request headers are not UTF-8"))?;
    let mut lines = header_text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "missing request line"))?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut headers = Vec::new();
    let mut content_length = 0_usize;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        if name == "content-length" {
            content_length = value
                .parse()
                .map_err(|_| io::Error::new(ErrorKind::InvalidData, "invalid content-length"))?;
        }
        headers.push((name, value));
    }
    if content_length > MAX_BODY_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "request body too large",
        ));
    }
    let mut body = vec![0_u8; content_length];
    stream.read_exact(&mut body)?;
    Ok(RawHttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn write_sse_headers(stream: &mut TcpStream) -> io::Result<()> {
    stream.write_all(
        b"HTTP/1.1 200 OK\r\n\
          Content-Type: text/event-stream\r\n\
          Cache-Control: no-cache\r\n\
          Connection: close\r\n\
          Transfer-Encoding: chunked\r\n\r\n",
    )?;
    stream.flush()
}

fn write_simple_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
}

fn write_chunk(stream: &mut TcpStream, payload: &str) -> io::Result<()> {
    write!(stream, "{:X}\r\n", payload.len())?;
    stream.write_all(payload.as_bytes())?;
    stream.write_all(b"\r\n")?;
    stream.flush()
}

fn write_final_chunk(stream: &mut TcpStream) -> io::Result<()> {
    stream.write_all(b"0\r\n\r\n")?;
    stream.flush()
}

fn chat_chunk(model: Option<&str>, delta: Value, finish_reason: Option<&str>) -> String {
    let payload = json!({
        "id": "chatcmpl-contract-probe",
        "object": "chat.completion.chunk",
        "created": 0,
        "model": model.unwrap_or("stub-model"),
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason,
        }],
    });
    format!("data: {payload}\n\n")
}

fn sse_content_delta(model: Option<&str>, content: &str) -> String {
    chat_chunk(
        model,
        json!({"role": "assistant", "content": content}),
        None,
    )
}

fn sse_finish_chunk(model: Option<&str>) -> String {
    chat_chunk(model, json!({}), Some("stop"))
}

fn sse_usage_chunk(model: Option<&str>) -> String {
    let payload = json!({
        "id": "chatcmpl-contract-probe",
        "object": "chat.completion.chunk",
        "created": 0,
        "model": model.unwrap_or("stub-model"),
        "choices": [],
        "usage": {
            "prompt_tokens": 1,
            "completion_tokens": 1,
            "total_tokens": 2,
        },
    });
    format!("data: {payload}\n\n")
}
