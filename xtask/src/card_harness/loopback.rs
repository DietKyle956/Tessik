//! Per-card loopback HTTP checks.

use std::env;
use std::net::{SocketAddr, TcpStream};
use std::process::Command;
use std::time::{Duration, Instant};

use tessik_contract::{CARD_BODY_MAX_BYTES, CARD_MOUNTED_FRAMES_MAX, FRAME_PATH_TOKEN_BYTES};
use tessik_core::{
    FRAME_BRIDGE_SCRIPT, FRAME_BRIDGE_SHA256, FramePolicyError, assemble_scripted_document,
    csp_sha256_source,
};
use tessik_hub::card_frame::{CardFrameError, CardFrameHandle, CardFrameRegistry};

use super::http::{self, Header, HttpResponse};

/// Single loopback containment check outcome.
#[derive(Debug)]
pub struct LoopbackCheckOutcome {
    pub name: &'static str,
    pub result: Result<(), String>,
}

type CheckRunner = fn(&tokio::runtime::Runtime) -> Result<(), String>;

/// Run every per-card loopback containment check against a fresh runtime.
pub fn loopback_containment_checks() -> Vec<LoopbackCheckOutcome> {
    let checks: [(&'static str, CheckRunner); 10] = [
        ("containment.loopback.exact-get", check_exact_get_runner),
        ("containment.loopback.get-only", check_get_only_runner),
        ("containment.loopback.uniform-404", check_uniform_404_runner),
        (
            "containment.loopback.token-shape-redaction",
            check_token_shape_redaction_runner,
        ),
        (
            "containment.loopback.no-token-logging",
            check_no_token_logging_runner,
        ),
        ("containment.loopback.teardown", check_teardown_runner),
        ("containment.loopback.frame-cap", check_frame_cap_runner),
        ("containment.loopback.isolation", check_isolation_runner),
        (
            "containment.loopback.raster-policy",
            check_raster_policy_runner,
        ),
        (
            "containment.loopback.bridge-hash-crlf",
            check_bridge_hash_crlf_runner,
        ),
    ];
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let detail = format!("failed to build tokio runtime: {error}");
            return checks
                .into_iter()
                .map(|(name, _)| LoopbackCheckOutcome {
                    name,
                    result: Err(detail.clone()),
                })
                .collect();
        }
    };
    let outcomes = checks
        .into_iter()
        .map(|(name, run)| {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&runtime)))
                .unwrap_or_else(|_| Err("check panicked".to_string()));
            LoopbackCheckOutcome { name, result }
        })
        .collect();
    drop(runtime);
    outcomes
}

fn send_request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> Result<HttpResponse, String> {
    let headers: Vec<Header> = headers
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect();
    http::request(port, method, path, &headers, &[]).map_err(|error| error.to_string())
}

fn token_from_url(url: &str, port: u16) -> Result<String, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "mounted frame URL is not an http loopback URL".to_string())?;
    let (authority, path) = rest
        .split_once('/')
        .ok_or_else(|| "mounted frame URL has no path token".to_string())?;
    let expected = format!("127.0.0.1:{port}");
    if authority != expected {
        return Err(format!(
            "mounted frame URL authority {authority:?} did not match {expected:?}"
        ));
    }
    if path.is_empty() || path.contains('/') || path.contains('?') || path.contains('#') {
        return Err("mounted frame URL path was not exactly one token segment".to_string());
    }
    Ok(path.to_string())
}

fn contains_token(haystack: &[u8], token: &str) -> bool {
    let needle = token.as_bytes();
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn assert_response_hygiene(response: &HttpResponse, tokens: &[&str]) -> Result<(), String> {
    for (name, value) in &response.headers {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("access-control-")
            || matches!(
                lower.as_str(),
                "set-cookie"
                    | "set-cookie2"
                    | "www-authenticate"
                    | "proxy-authenticate"
                    | "authorization"
            )
        {
            return Err(format!("unexpected browser/auth response header {name}"));
        }
        for token in tokens {
            if name.contains(token) || value.contains(token) {
                return Err(format!("response header {name} leaked the path token"));
            }
        }
    }
    for token in tokens {
        if contains_token(&response.body, token) {
            return Err("response body leaked the path token".to_string());
        }
    }
    Ok(())
}

fn assert_safe_headers(response: &HttpResponse, expected: &[(&str, &str)]) -> Result<(), String> {
    for (name, expected_value) in expected {
        let actual = response
            .header(name)
            .ok_or_else(|| format!("missing response header {name}"))?;
        if actual != *expected_value {
            return Err(format!(
                "response header {name} was {actual:?}, expected {expected_value:?}"
            ));
        }
    }
    Ok(())
}

struct LiveFrame {
    handle: Option<CardFrameHandle>,
    port: u16,
    url: String,
    token: String,
}

impl LiveFrame {
    async fn mount(
        registry: &CardFrameRegistry,
        document_id: &str,
        body: &str,
    ) -> Result<Self, String> {
        let handle = registry
            .mount(document_id, body)
            .await
            .map_err(|error| format!("mount {document_id}: {error}"))?;
        let port = handle.port();
        let url = handle.url();
        let token = match token_from_url(&url, port) {
            Ok(token) => token,
            Err(error) => {
                handle.shutdown().await;
                return Err(error);
            }
        };
        Ok(Self {
            handle: Some(handle),
            port,
            url,
            token,
        })
    }

    async fn shutdown(mut self) {
        if let Some(handle) = self.handle.take() {
            handle.shutdown().await;
        }
    }

    fn drop_handle(&mut self) {
        drop(self.handle.take());
    }

    fn debug_handle(&self) -> Option<String> {
        self.handle.as_ref().map(|handle| format!("{handle:?}"))
    }
}

async fn shutdown_all(mut frames: Vec<LiveFrame>) {
    for frame in frames.drain(..) {
        frame.shutdown().await;
    }
}

fn doc_id(index: u32) -> String {
    format!("0190d8f0-0000-7000-8000-{index:012}")
}

const NOT_FOUND_SAFE_HEADERS: [(&str, &str); 4] = [
    ("content-type", "text/plain; charset=utf-8"),
    ("x-content-type-options", "nosniff"),
    ("cache-control", "no-store"),
    ("referrer-policy", "no-referrer"),
];

fn assert_404_response(response: &HttpResponse, tokens: &[&str]) -> Result<(), String> {
    if response.status != 404 {
        return Err(format!("expected 404 status, got {}", response.status));
    }
    if response.body != b"not found" {
        return Err(format!(
            "expected uniform 404 body, got {} bytes",
            response.body.len()
        ));
    }
    assert_safe_headers(response, &NOT_FOUND_SAFE_HEADERS)?;
    assert_response_hygiene(response, tokens)
}

fn comparable_headers(response: &HttpResponse) -> Vec<(String, String)> {
    let mut headers: Vec<_> = response
        .headers
        .iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("date"))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.clone()))
        .collect();
    headers.sort();
    headers
}

fn assert_same_404(
    response: &HttpResponse,
    baseline: &HttpResponse,
    tokens: &[&str],
) -> Result<(), String> {
    assert_404_response(response, tokens)?;
    if response.body != baseline.body {
        return Err("404 response body was not identical across rejections".to_string());
    }
    if comparable_headers(response) != comparable_headers(baseline) {
        return Err("404 response headers were not identical across rejections".to_string());
    }
    Ok(())
}

fn decode_base64url_no_pad(input: &str) -> Result<Vec<u8>, String> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'-' => Some(62),
            b'_' => Some(63),
            _ => None,
        }
    }
    if input.contains('=') {
        return Err("base64url token must be unpadded".to_string());
    }
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err("base64url token has an invalid length".to_string());
    }
    let mut output = Vec::with_capacity(bytes.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in bytes {
        let digit =
            value(byte).ok_or_else(|| "token contains a non-base64url character".to_string())?;
        buffer = (buffer << 6) | u32::from(digit);
        bits += 6;
        while bits >= 8 {
            bits -= 8;
            output.push(((buffer >> bits) & 0xFF) as u8);
        }
        if bits == 0 {
            buffer = 0;
        } else {
            buffer &= (1 << bits) - 1;
        }
    }
    if buffer != 0 {
        return Err("base64url token has non-zero padding bits".to_string());
    }
    Ok(output)
}

fn wait_until_connection_refused(port: u16) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    loop {
        match TcpStream::connect_timeout(&addr, Duration::from_millis(100)) {
            Ok(stream) => {
                drop(stream);
                if Instant::now() >= deadline {
                    return Err(format!(
                        "listener on 127.0.0.1:{port} still accepted connections after teardown"
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return Ok(()),
        }
    }
}

fn check_exact_get_runner(runtime: &tokio::runtime::Runtime) -> Result<(), String> {
    runtime.block_on(check_exact_get())
}

async fn check_exact_get() -> Result<(), String> {
    let registry = CardFrameRegistry::new();
    let mut frames = Vec::new();
    let result = async {
        let document_id = doc_id(1);
        let body = "<p>EXACT-GET-MARKER</p><script>alert(1)</script>\
                    <img src=\"data:image/png;base64,iVBORw0KGgo=\">";
        let frame = LiveFrame::mount(&registry, &document_id, body).await?;
        let port = frame.port;
        let token = frame.token.clone();
        let url = frame.url.clone();
        frames.push(frame);
        let expected_url = format!("http://127.0.0.1:{port}/{token}");
        if url != expected_url {
            return Err("mounted frame URL was not the exact loopback token URL".to_string());
        }
        let expected = assemble_scripted_document(&document_id, body)
            .map_err(|error| format!("core document assembly failed: {error}"))?;
        let host = format!("127.0.0.1:{port}");
        let response = send_request(
            port,
            "GET",
            &format!("/{token}"),
            &[("Host", host.as_str())],
        )?;
        if response.status != 200 {
            return Err(format!("exact GET returned status {}", response.status));
        }
        assert_safe_headers(
            &response,
            &[
                ("content-type", "text/html; charset=utf-8"),
                ("content-security-policy", expected.csp.as_str()),
                ("x-content-type-options", "nosniff"),
                ("cache-control", "no-store"),
                ("referrer-policy", "no-referrer"),
            ],
        )?;
        if response.body != expected.html.as_bytes() {
            return Err("exact GET body did not match the assembled document".to_string());
        }
        assert_response_hygiene(&response, &[token.as_str()])?;
        Ok(())
    }
    .await;
    shutdown_all(frames).await;
    result
}

fn check_get_only_runner(runtime: &tokio::runtime::Runtime) -> Result<(), String> {
    runtime.block_on(check_get_only())
}

async fn check_get_only() -> Result<(), String> {
    let registry = CardFrameRegistry::new();
    let mut frames = Vec::new();
    let result = async {
        let frame = LiveFrame::mount(&registry, &doc_id(10), "<p>GET-ONLY-MARKER</p>").await?;
        let port = frame.port;
        let token = frame.token.clone();
        frames.push(frame);
        let host = format!("127.0.0.1:{port}");
        let path = format!("/{token}");
        let mut non_head = Vec::new();
        for method in ["POST", "PUT", "PATCH", "DELETE"] {
            let response = send_request(port, method, &path, &[("Host", host.as_str())])?;
            assert_404_response(&response, &[token.as_str()])?;
            if response.body_text().contains("GET-ONLY-MARKER") {
                return Err(format!("{method} served the document body"));
            }
            non_head.push((method, response));
        }
        let baseline = &non_head
            .first()
            .ok_or_else(|| "missing non-GET baseline response".to_string())?
            .1;
        for (method, response) in &non_head[1..] {
            assert_same_404(response, baseline, &[token.as_str()])?;
            if response.body_text().contains("GET-ONLY-MARKER") {
                return Err(format!("{method} served the document body"));
            }
        }
        let head = send_request(port, "HEAD", &path, &[("Host", host.as_str())])?;
        if head.status != 404 {
            return Err(format!("HEAD returned status {}", head.status));
        }
        if !head.body.is_empty() {
            return Err("HEAD response carried a body".to_string());
        }
        assert_safe_headers(&head, &NOT_FOUND_SAFE_HEADERS)?;
        assert_response_hygiene(&head, &[token.as_str()])?;
        Ok(())
    }
    .await;
    shutdown_all(frames).await;
    result
}

fn check_uniform_404_runner(runtime: &tokio::runtime::Runtime) -> Result<(), String> {
    runtime.block_on(check_uniform_404())
}

async fn check_uniform_404() -> Result<(), String> {
    let registry = CardFrameRegistry::new();
    let mut frames = Vec::new();
    let result = async {
        let first = LiveFrame::mount(&registry, &doc_id(11), "<p>FIRST-404-BODY</p>").await?;
        let first_port = first.port;
        let first_token = first.token.clone();
        frames.push(first);
        let second = LiveFrame::mount(&registry, &doc_id(12), "<p>SECOND-404-BODY</p>").await?;
        let second_port = second.port;
        let second_token = second.token.clone();
        frames.push(second);

        let first_host = format!("127.0.0.1:{first_port}");
        let second_host = format!("127.0.0.1:{second_port}");
        let token_path = format!("/{first_token}");
        let wrong_localhost = format!("localhost:{first_port}");
        let other_port = if first_port == u16::MAX {
            first_port - 1
        } else {
            first_port + 1
        };
        let wrong_port_host = format!("127.0.0.1:{other_port}");
        let baseline = send_request(
            first_port,
            "GET",
            &token_path,
            &[("Host", wrong_localhost.as_str())],
        )?;
        let tokens = [first_token.as_str(), second_token.as_str()];
        assert_404_response(&baseline, &tokens)?;
        let verify = |port: u16, path: &str, headers: &[(&str, &str)]| -> Result<(), String> {
            let response = send_request(port, "GET", path, headers)?;
            assert_same_404(&response, &baseline, &tokens)
        };
        verify(
            first_port,
            &token_path,
            &[("Host", wrong_port_host.as_str())],
        )?;
        let no_headers: [(&str, &str); 0] = [];
        verify(first_port, &token_path, &no_headers)?;
        verify(
            first_port,
            &token_path,
            &[("Host", first_host.as_str()), ("Host", first_host.as_str())],
        )?;
        verify(
            first_port,
            &token_path,
            &[
                ("Host", first_host.as_str()),
                ("Host", wrong_localhost.as_str()),
            ],
        )?;
        let exact_headers = [("Host", first_host.as_str())];
        let wrong_token = if first_token.chars().all(|character| character == 'A') {
            "B".repeat(first_token.len())
        } else {
            "A".repeat(first_token.len())
        };
        verify(first_port, &format!("/{wrong_token}"), &exact_headers)?;
        verify(first_port, "/not-this-token", &exact_headers)?;
        verify(first_port, &format!("/{first_token}/extra"), &exact_headers)?;
        verify(first_port, &format!("/{first_token}/"), &exact_headers)?;
        verify(first_port, &format!("/x/{first_token}"), &exact_headers)?;
        verify(
            first_port,
            &format!("/{first_token}?draft=1"),
            &exact_headers,
        )?;
        verify(first_port, &format!("/{first_token}?"), &exact_headers)?;
        verify(
            first_port,
            &format!("/{first_token}%23frag"),
            &exact_headers,
        )?;
        verify(first_port, &format!("/#{first_token}"), &exact_headers)?;
        verify(first_port, &format!("/{first_token}/#frag"), &exact_headers)?;
        let second_exact = [("Host", second_host.as_str())];
        verify(second_port, &format!("/{first_token}"), &second_exact)?;
        verify(first_port, &format!("/{second_token}"), &exact_headers)?;
        Ok(())
    }
    .await;
    shutdown_all(frames).await;
    result
}

fn check_token_shape_redaction_runner(runtime: &tokio::runtime::Runtime) -> Result<(), String> {
    runtime.block_on(check_token_shape_redaction())
}

async fn check_token_shape_redaction() -> Result<(), String> {
    let registry = CardFrameRegistry::new();
    let mut frames = Vec::new();
    let result = async {
        let first = LiveFrame::mount(&registry, &doc_id(13), "<p>TOKEN-ONE</p>").await?;
        let first_port = first.port;
        let first_token = first.token.clone();
        let first_url = first.url.clone();
        let first_debug = first
            .debug_handle()
            .ok_or_else(|| "mounted frame handle was missing".to_string())?;
        frames.push(first);
        let second = LiveFrame::mount(&registry, &doc_id(14), "<p>TOKEN-TWO</p>").await?;
        let second_token = second.token.clone();
        frames.push(second);
        let expected_token_length = (FRAME_PATH_TOKEN_BYTES * 8).div_ceil(6);
        for token in [&first_token, &second_token] {
            if token.len() != expected_token_length {
                return Err(format!(
                    "token length was {}, expected {expected_token_length}",
                    token.len()
                ));
            }
            if token.contains('=')
                || !token
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            {
                return Err("token was not unpadded base64url".to_string());
            }
            let decoded = decode_base64url_no_pad(token)?;
            if decoded.len() != FRAME_PATH_TOKEN_BYTES {
                return Err(format!(
                    "decoded token length was {}, expected {FRAME_PATH_TOKEN_BYTES} bytes",
                    decoded.len()
                ));
            }
        }
        if first_token == second_token {
            return Err("tokens were not unique across mounts".to_string());
        }
        if first_debug.contains(&first_token)
            || first_debug.contains(&first_url)
            || !first_debug.contains("redacted")
        {
            return Err("CardFrameHandle Debug output did not redact the URL/token".to_string());
        }
        let host = format!("127.0.0.1:{first_port}");
        let tokens = [first_token.as_str(), second_token.as_str()];
        let response = send_request(
            first_port,
            "GET",
            &format!("/{first_token}"),
            &[("Host", host.as_str())],
        )?;
        if response.status != 200 {
            return Err(format!(
                "token mount GET returned status {}",
                response.status
            ));
        }
        assert_response_hygiene(&response, &tokens)?;
        let not_found = send_request(
            first_port,
            "GET",
            &format!("/{second_token}"),
            &[("Host", host.as_str())],
        )?;
        assert_404_response(&not_found, &tokens)?;

        let invalid_id = match registry.mount("bad id!", "<p>x</p>").await {
            Ok(handle) => {
                handle.shutdown().await;
                return Err("invalid document id was mounted".to_string());
            }
            Err(error) => error,
        };
        if !matches!(
            &invalid_id,
            CardFrameError::Policy(FramePolicyError::InvalidDocumentId)
        ) {
            return Err(format!(
                "invalid document id returned unexpected error: {invalid_id:?}"
            ));
        }
        if invalid_id.to_string() != FramePolicyError::InvalidDocumentId.to_string() {
            return Err("invalid document id error display was not sanitized".to_string());
        }

        let secret_body = "<img src=\"https://example.invalid/secret-path-marker.png\">";
        let invalid_body = match registry.mount(&doc_id(15), secret_body).await {
            Ok(handle) => {
                handle.shutdown().await;
                return Err("invalid body was mounted".to_string());
            }
            Err(error) => error,
        };
        if !matches!(
            &invalid_body,
            CardFrameError::Policy(FramePolicyError::InvalidBody)
        ) {
            return Err(format!(
                "invalid body returned unexpected error: {invalid_body:?}"
            ));
        }
        let display = invalid_body.to_string();
        let debug = format!("{invalid_body:?}");
        if display != FramePolicyError::InvalidBody.to_string() {
            return Err("invalid body error display was not sanitized".to_string());
        }
        if display.contains("secret-path-marker")
            || display.contains("example.invalid")
            || debug.contains("secret-path-marker")
            || debug.contains("example.invalid")
        {
            return Err("invalid body error leaked body content".to_string());
        }
        Ok(())
    }
    .await;
    shutdown_all(frames).await;
    result
}

/// Environment variable that switches `xtask` into the hidden loopback logging
/// probe mode. Set only on the probe child process.
pub const LOGGING_PROBE_ENV: &str = "TESSIK_LOOPBACK_LOGGING_PROBE";
const LOGGING_PROBE_TOKEN_PREFIX: &str = "tessik-loopback-probe-token=";
const LOGGING_PROBE_URL_PREFIX: &str = "tessik-loopback-probe-url=";

fn encode_probe_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut encoded = String::new();
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 {
            encoded.push(',');
        }
        let _ = write!(encoded, "{byte}");
    }
    encoded
}

fn decode_probe_bytes(encoded: &str) -> Result<Vec<u8>, String> {
    if encoded.is_empty() {
        return Ok(Vec::new());
    }
    encoded
        .split(',')
        .map(|part| {
            part.parse::<u8>()
                .map_err(|error| format!("invalid logging probe byte {part:?}: {error}"))
        })
        .collect()
}

fn probe_report_value(stdout: &str, prefix: &str) -> Result<String, String> {
    stdout
        .lines()
        .find_map(|line| {
            line.find(prefix)
                .map(|start| line[start + prefix.len()..].to_string())
        })
        .ok_or_else(|| format!("logging probe did not report {prefix}"))
}

fn assert_probe_output_does_not_leak(
    stdout: &str,
    stderr: &str,
    url: &str,
    token: &str,
) -> Result<(), String> {
    for (stream_name, stream) in [("stdout", stdout), ("stderr", stderr)] {
        if contains_token(stream.as_bytes(), url) {
            return Err(format!(
                "card frame probe wrote the token URL to {stream_name}"
            ));
        }
        if contains_token(stream.as_bytes(), token) {
            return Err(format!(
                "card frame probe wrote the path token to {stream_name}"
            ));
        }
    }
    Ok(())
}

fn check_no_token_logging_runner(_runtime: &tokio::runtime::Runtime) -> Result<(), String> {
    check_no_token_logging()
}

fn check_no_token_logging() -> Result<(), String> {
    // Run the mount and HTTP probe in an isolated child process so its process
    // stdout/stderr can be captured without mutating this test process's
    // global descriptors. The probe reports the random token and URL encoded
    // as decimal bytes so the report itself cannot satisfy the leak scan.
    let executable = env::current_exe()
        .map_err(|error| format!("resolving loopback logging probe binary: {error}"))?;
    let mut probe = Command::new(&executable);
    probe.env(LOGGING_PROBE_ENV, "1");
    if cfg!(test) {
        probe
            .arg("loopback_no_token_logging_probe")
            .arg("--nocapture")
            .arg("--test-threads=1");
    }
    let output = probe
        .output()
        .map_err(|error| format!("spawning loopback logging probe: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "loopback logging probe failed with status {}",
            output.status
        ));
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|_| "loopback logging probe stdout was not valid UTF-8".to_string())?;
    let stderr = String::from_utf8(output.stderr)
        .map_err(|_| "loopback logging probe stderr was not valid UTF-8".to_string())?;
    let token = String::from_utf8(decode_probe_bytes(&probe_report_value(
        &stdout,
        LOGGING_PROBE_TOKEN_PREFIX,
    )?)?)
    .map_err(|_| "loopback logging probe token was not valid UTF-8".to_string())?;
    let url = String::from_utf8(decode_probe_bytes(&probe_report_value(
        &stdout,
        LOGGING_PROBE_URL_PREFIX,
    )?)?)
    .map_err(|_| "loopback logging probe URL was not valid UTF-8".to_string())?;
    if token.is_empty() || url.is_empty() {
        return Err("loopback logging probe reported an empty token or URL".to_string());
    }
    assert_probe_output_does_not_leak(&stdout, &stderr, &url, &token)
}

/// Run the real mount/GET/404/HEAD/error/shutdown probe and write its encoded
/// token/URL report to stdout.
pub fn run_logging_probe() -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| format!("failed to build logging probe runtime: {error}"))?;
    let report = runtime.block_on(async {
        let registry = CardFrameRegistry::new();
        let mut frames = Vec::new();
        let result = async {
            let frame =
                LiveFrame::mount(&registry, &doc_id(200), "<p>LOGGING-PROBE-MARKER</p>").await?;
            let port = frame.port;
            let token = frame.token.clone();
            let url = frame.url.clone();
            frames.push(frame);
            let host = format!("127.0.0.1:{port}");
            let path = format!("/{token}");
            let ok = send_request(port, "GET", &path, &[("Host", host.as_str())])?;
            if ok.status != 200 {
                return Err(format!("logging probe GET returned status {}", ok.status));
            }
            let rejected_host = send_request(port, "GET", &path, &[("Host", "localhost")])?;
            if rejected_host.status != 404 {
                return Err(format!(
                    "logging probe wrong-host GET returned status {}",
                    rejected_host.status
                ));
            }
            let rejected_method = send_request(port, "HEAD", &path, &[("Host", host.as_str())])?;
            if rejected_method.status != 404 {
                return Err(format!(
                    "logging probe HEAD returned status {}",
                    rejected_method.status
                ));
            }
            let invalid = registry.mount("bad id!", "<p>logging-probe</p>").await;
            if let Ok(handle) = invalid {
                handle.shutdown().await;
                return Err("logging probe invalid document id mounted".to_string());
            }
            Ok((url, token))
        }
        .await;
        shutdown_all(frames).await;
        result
    })?;
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    writeln!(
        stdout,
        "{LOGGING_PROBE_TOKEN_PREFIX}{}",
        encode_probe_bytes(report.1.as_bytes())
    )
    .and_then(|_| {
        writeln!(
            stdout,
            "{LOGGING_PROBE_URL_PREFIX}{}",
            encode_probe_bytes(report.0.as_bytes())
        )
    })
    .and_then(|_| stdout.flush())
    .map_err(|error| format!("writing logging probe report: {error}"))
}

fn check_teardown_runner(runtime: &tokio::runtime::Runtime) -> Result<(), String> {
    runtime.block_on(check_teardown())
}

async fn check_teardown() -> Result<(), String> {
    let registry = CardFrameRegistry::new();
    let mut frames = Vec::new();
    let result = async {
        let frame = LiveFrame::mount(&registry, &doc_id(20), "<p>TEARDOWN-ONE</p>").await?;
        let port = frame.port;
        let token = frame.token.clone();
        frames.push(frame);
        let host = format!("127.0.0.1:{port}");
        let live = send_request(
            port,
            "GET",
            &format!("/{token}"),
            &[("Host", host.as_str())],
        )?;
        if live.status != 200 {
            return Err(format!(
                "teardown fixture GET returned status {}",
                live.status
            ));
        }
        let shutdown_frame = frames
            .pop()
            .ok_or_else(|| "missing teardown frame".to_string())?;
        shutdown_frame.shutdown().await;
        wait_until_connection_refused(port)?;

        let replacement = LiveFrame::mount(&registry, &doc_id(21), "<p>TEARDOWN-TWO</p>").await?;
        let dropped_port = replacement.port;
        let dropped_token = replacement.token.clone();
        frames.push(replacement);
        let dropped_host = format!("127.0.0.1:{dropped_port}");
        let live = send_request(
            dropped_port,
            "GET",
            &format!("/{dropped_token}"),
            &[("Host", dropped_host.as_str())],
        )?;
        if live.status != 200 {
            return Err(format!("replacement GET returned status {}", live.status));
        }
        let mut dropped = frames
            .pop()
            .ok_or_else(|| "missing replacement frame".to_string())?;
        dropped.drop_handle();
        wait_until_connection_refused(dropped_port)?;

        let after_drop = LiveFrame::mount(&registry, &doc_id(22), "<p>TEARDOWN-THREE</p>").await?;
        let after_port = after_drop.port;
        let after_token = after_drop.token.clone();
        frames.push(after_drop);
        let after_host = format!("127.0.0.1:{after_port}");
        let live = send_request(
            after_port,
            "GET",
            &format!("/{after_token}"),
            &[("Host", after_host.as_str())],
        )?;
        if live.status != 200 {
            return Err(format!("post-teardown GET returned status {}", live.status));
        }
        Ok(())
    }
    .await;
    shutdown_all(frames).await;
    result
}

fn check_frame_cap_runner(runtime: &tokio::runtime::Runtime) -> Result<(), String> {
    runtime.block_on(check_frame_cap())
}

async fn check_frame_cap() -> Result<(), String> {
    if CARD_MOUNTED_FRAMES_MAX != 8 {
        return Err(format!(
            "mounted frame cap is {CARD_MOUNTED_FRAMES_MAX}, expected 8"
        ));
    }
    let registry = CardFrameRegistry::new();
    let mut frames = Vec::new();
    let result = async {
        for index in 0..CARD_MOUNTED_FRAMES_MAX {
            let body = format!("<p>CAP-FRAME-{index}</p>");
            let frame = LiveFrame::mount(&registry, &doc_id(30 + index as u32), &body).await?;
            frames.push(frame);
        }
        let overflow = match registry.mount(&doc_id(40), "<p>CAP-OVERFLOW</p>").await {
            Ok(handle) => {
                handle.shutdown().await;
                return Err("ninth concurrent mount succeeded".to_string());
            }
            Err(error) => error,
        };
        if !matches!(&overflow, CardFrameError::FrameLimitReached) {
            return Err(format!(
                "ninth mount returned unexpected error: {overflow:?}"
            ));
        }
        if overflow.to_string() != "mounted card frame limit reached" {
            return Err("frame limit error display was not sanitized".to_string());
        }
        if overflow.to_string().contains("token") || format!("{overflow:?}").contains("token") {
            return Err("frame limit error exposed token material".to_string());
        }
        let invalid_body = match registry
            .mount(&doc_id(41), "<img src=\"https://example.com/cap.png\">")
            .await
        {
            Ok(handle) => {
                handle.shutdown().await;
                return Err("policy-invalid body mounted at cap".to_string());
            }
            Err(error) => error,
        };
        if !matches!(
            &invalid_body,
            CardFrameError::Policy(FramePolicyError::InvalidBody)
        ) {
            return Err(format!(
                "policy-invalid body at cap returned unexpected error: {invalid_body:?}"
            ));
        }
        if invalid_body.to_string() != FramePolicyError::InvalidBody.to_string() {
            return Err("policy-invalid body at cap error was not sanitized".to_string());
        }
        let invalid_id = match registry.mount("bad id!", "<p>x</p>").await {
            Ok(handle) => {
                handle.shutdown().await;
                return Err("policy-invalid id mounted at cap".to_string());
            }
            Err(error) => error,
        };
        if !matches!(
            &invalid_id,
            CardFrameError::Policy(FramePolicyError::InvalidDocumentId)
        ) {
            return Err(format!(
                "policy-invalid id at cap returned unexpected error: {invalid_id:?}"
            ));
        }
        if invalid_id.to_string() != FramePolicyError::InvalidDocumentId.to_string() {
            return Err("policy-invalid id at cap error was not sanitized".to_string());
        }

        let shutdown_frame = frames.pop().ok_or_else(|| "missing cap frame".to_string())?;
        let shutdown_port = shutdown_frame.port;
        shutdown_frame.shutdown().await;
        wait_until_connection_refused(shutdown_port)?;
        let invalid_freed_slot = match registry.mount(&doc_id(44), "<img src=\"\">").await {
            Ok(handle) => {
                handle.shutdown().await;
                return Err("policy-invalid body mounted on a freed slot".to_string());
            }
            Err(error) => error,
        };
        if !matches!(
            &invalid_freed_slot,
            CardFrameError::Policy(FramePolicyError::InvalidBody)
        ) {
            return Err(format!(
                "policy-invalid body on a freed slot returned unexpected error: {invalid_freed_slot:?}"
            ));
        }
        let replacement =
            LiveFrame::mount(&registry, &doc_id(42), "<p>CAP-REPLACEMENT</p>").await?;
        frames.push(replacement);

        let mut dropped = frames
            .pop()
            .ok_or_else(|| "missing cap replacement".to_string())?;
        let dropped_port = dropped.port;
        dropped.drop_handle();
        wait_until_connection_refused(dropped_port)?;
        let after_drop =
            LiveFrame::mount(&registry, &doc_id(43), "<p>CAP-AFTER-DROP</p>").await?;
        frames.push(after_drop);

        if frames.len() != CARD_MOUNTED_FRAMES_MAX {
            return Err(format!(
                "expected {} mounted frames after replacements, got {}",
                CARD_MOUNTED_FRAMES_MAX,
                frames.len()
            ));
        }
        Ok(())
    }
    .await;
    shutdown_all(frames).await;
    result
}

fn check_isolation_runner(runtime: &tokio::runtime::Runtime) -> Result<(), String> {
    runtime.block_on(check_isolation())
}

async fn check_isolation() -> Result<(), String> {
    let registry = CardFrameRegistry::new();
    let mut frames = Vec::new();
    let result = async {
        let frame_a =
            LiveFrame::mount(&registry, &doc_id(50), "<p>ISOLATION-ALPHA-MARKER</p>").await?;
        let port_a = frame_a.port;
        let token_a = frame_a.token.clone();
        frames.push(frame_a);
        let frame_b =
            LiveFrame::mount(&registry, &doc_id(51), "<p>ISOLATION-BETA-MARKER</p>").await?;
        let port_b = frame_b.port;
        let token_b = frame_b.token.clone();
        frames.push(frame_b);
        if port_a == port_b {
            return Err("isolated mounts shared a port".to_string());
        }
        if token_a == token_b {
            return Err("isolated mounts shared a token".to_string());
        }
        let host_a = format!("127.0.0.1:{port_a}");
        let host_b = format!("127.0.0.1:{port_b}");
        let tokens = [token_a.as_str(), token_b.as_str()];
        let response_a = send_request(
            port_a,
            "GET",
            &format!("/{token_a}"),
            &[("Host", host_a.as_str())],
        )?;
        let response_b = send_request(
            port_b,
            "GET",
            &format!("/{token_b}"),
            &[("Host", host_b.as_str())],
        )?;
        if response_a.status != 200 || response_b.status != 200 {
            return Err(format!(
                "isolated GETs returned statuses {} and {}",
                response_a.status, response_b.status
            ));
        }
        let text_a = response_a.body_text();
        let text_b = response_b.body_text();
        if !text_a.contains("ISOLATION-ALPHA-MARKER") || text_a.contains("ISOLATION-BETA-MARKER") {
            return Err("first listener did not serve only its own body".to_string());
        }
        if !text_b.contains("ISOLATION-BETA-MARKER") || text_b.contains("ISOLATION-ALPHA-MARKER") {
            return Err("second listener did not serve only its own body".to_string());
        }
        assert_response_hygiene(&response_a, &tokens)?;
        assert_response_hygiene(&response_b, &tokens)?;
        let cross_ab = send_request(
            port_b,
            "GET",
            &format!("/{token_a}"),
            &[("Host", host_b.as_str())],
        )?;
        assert_404_response(&cross_ab, &tokens)?;
        let cross_host_response = send_request(
            port_a,
            "GET",
            &format!("/{token_b}"),
            &[("Host", host_a.as_str())],
        )?;
        assert_404_response(&cross_host_response, &tokens)?;
        Ok(())
    }
    .await;
    shutdown_all(frames).await;
    result
}

fn check_raster_policy_runner(runtime: &tokio::runtime::Runtime) -> Result<(), String> {
    runtime.block_on(check_raster_policy())
}

async fn check_raster_policy() -> Result<(), String> {
    let registry = CardFrameRegistry::new();
    let mut frames = Vec::new();
    let result = async {
        let accepted = [
            (
                "png",
                "<img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=\">",
            ),
            (
                "jpeg",
                "<img src=\"data:image/jpeg;base64,/9j/4AAQSkZJRgABAQEASABIAA==\">",
            ),
            (
                "gif",
                "<img src=\"data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==\">",
            ),
            (
                "webp",
                "<img src=\"data:image/webp;base64,UklGRiIAAABXRUJQVlA4IBYAAAAwAQCdASoBAAEAAUAmJaQAA3AA/vuUAAA=\">",
            ),
        ];
        for (index, (name, body)) in accepted.iter().enumerate() {
            let frame = LiveFrame::mount(&registry, &doc_id(60 + index as u32), body)
                .await
                .map_err(|error| format!("inline {name} image was rejected: {error}"))?;
            let port = frame.port;
            let token = frame.token.clone();
            frames.push(frame);
            let host = format!("127.0.0.1:{port}");
            let response = send_request(
                port,
                "GET",
                &format!("/{token}"),
                &[("Host", host.as_str())],
            )?;
            if response.status != 200 {
                return Err(format!(
                    "inline {name} image mount GET returned status {}",
                    response.status
                ));
            }
        }
        shutdown_all(std::mem::take(&mut frames)).await;

        let rejected = [
            ("external", "<img src=\"https://example.com/remote.png\">"),
            (
                "svg",
                "<img src=\"data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=\">",
            ),
            ("html", "<img src=\"data:text/html;base64,PGgxPg==\">"),
            ("xml", "<img src=\"data:application/xml;base64,PHgvPg==\">"),
            ("pdf", "<img src=\"data:application/pdf;base64,JVBERi0=\">"),
            ("font", "<img src=\"data:font/woff2;base64,AAAA\">"),
            ("audio", "<img src=\"data:audio/mpeg;base64,AAAA\">"),
            ("video", "<img src=\"data:video/mp4;base64,AAAA\">"),
            ("malformed-empty", "<img src=\"\">"),
            ("malformed-data", "<img src=\"data:image/png\">"),
        ];
        for (index, (name, body)) in rejected.iter().enumerate() {
            let error = match registry.mount(&doc_id(70 + index as u32), body).await {
                Ok(handle) => {
                    handle.shutdown().await;
                    return Err(format!("disallowed inline media {name} was accepted"));
                }
                Err(error) => error,
            };
            if !matches!(
                &error,
                CardFrameError::Policy(FramePolicyError::InvalidBody)
            ) {
                return Err(format!(
                    "disallowed inline media {name} returned unexpected error: {error:?}"
                ));
            }
            let display = error.to_string();
            let debug = format!("{error:?}");
            if display != FramePolicyError::InvalidBody.to_string() {
                return Err(format!(
                    "disallowed inline media {name} error display was not sanitized"
                ));
            }
            if display.contains("example.com")
                || debug.contains("example.com")
                || display.contains("data:")
                || debug.contains("data:")
            {
                return Err(format!(
                    "disallowed inline media {name} error leaked body content"
                ));
            }
        }
        let oversized = "x".repeat(CARD_BODY_MAX_BYTES + 1);
        let error = match registry.mount(&doc_id(80), &oversized).await {
            Ok(handle) => {
                handle.shutdown().await;
                return Err("oversized body was accepted".to_string());
            }
            Err(error) => error,
        };
        if !matches!(
            &error,
            CardFrameError::Policy(FramePolicyError::InvalidBody)
        ) {
            return Err(format!(
                "oversized body returned unexpected error: {error:?}"
            ));
        }
        if error.to_string() != FramePolicyError::InvalidBody.to_string() {
            return Err("oversized body error display was not sanitized".to_string());
        }

        for index in 0..CARD_MOUNTED_FRAMES_MAX {
            let body = format!("<p>RASTER-SLOT-{index}</p>");
            let frame = LiveFrame::mount(&registry, &doc_id(90 + index as u32), &body)
                .await
                .map_err(|error| {
                    format!("slot {index} after rejected bodies failed to mount: {error}")
                })?;
            frames.push(frame);
        }
        Ok(())
    }
    .await;
    shutdown_all(frames).await;
    result
}

fn check_bridge_hash_crlf_runner(runtime: &tokio::runtime::Runtime) -> Result<(), String> {
    runtime.block_on(check_bridge_hash_crlf())
}

async fn check_bridge_hash_crlf() -> Result<(), String> {
    const SCRIPT_CSP_SOURCE_EXPECTED: &str =
        "'sha256-wpN3pHOJg4wfHiikUaAxsdhu7ZP8zXhm5aZ+OS31NBc='";
    const LF_BODY: &str = "<p>CRLF-HASH-MARKER</p><script>var a = 1;\nvar b = 2;\n</script>";
    const CRLF_BODY: &str = "<p>CRLF-HASH-MARKER</p><script>var a = 1;\r\nvar b = 2;\r\n</script>";
    let bridge_csp_source = csp_sha256_source(FRAME_BRIDGE_SHA256)
        .map_err(|error| format!("deriving pinned bridge CSP source: {error}"))?;
    let expected_script_directive =
        format!("script-src {bridge_csp_source} {SCRIPT_CSP_SOURCE_EXPECTED}");
    let registry = CardFrameRegistry::new();
    let mut frames = Vec::new();
    let result = async {
        let mut script_directives = Vec::new();
        let mut csps = Vec::new();
        for (index, (body, document_id)) in [(LF_BODY, doc_id(100)), (CRLF_BODY, doc_id(101))]
            .into_iter()
            .enumerate()
        {
            let frame = LiveFrame::mount(&registry, &document_id, body).await?;
            let port = frame.port;
            let token = frame.token.clone();
            frames.push(frame);
            let host = format!("127.0.0.1:{port}");
            let response = send_request(
                port,
                "GET",
                &format!("/{token}"),
                &[("Host", host.as_str())],
            )?;
            if response.status != 200 {
                return Err(format!(
                    "bridge fixture {index} GET returned status {}",
                    response.status
                ));
            }
            let csp = response
                .header("content-security-policy")
                .ok_or_else(|| "bridge fixture missing CSP header".to_string())?
                .to_string();
            let html = response.body_text();
            if !csp.contains(&expected_script_directive) {
                return Err(format!(
                    "bridge fixture {index} CSP missing pinned bridge or LF-normalized script hash"
                ));
            }
            let expected_bridge_element =
                format!("<script data-tessik-bridge=\"true\">{FRAME_BRIDGE_SCRIPT}</script>");
            if !html.contains(&expected_bridge_element) {
                return Err(format!(
                    "bridge fixture {index} HTML did not embed the shared bridge script verbatim"
                ));
            }
            let expected_meta =
                format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">");
            if !html.contains(&expected_meta) {
                return Err(format!(
                    "bridge fixture {index} meta CSP did not match the response CSP header"
                ));
            }
            let script_directive = csp
                .split(';')
                .map(str::trim)
                .find(|part| part.starts_with("script-src "))
                .ok_or_else(|| format!("bridge fixture {index} CSP missing script-src directive"))?
                .to_string();
            script_directives.push(script_directive);
            csps.push(csp);
            assert_response_hygiene(&response, &[token.as_str()])?;
        }
        if script_directives.len() != 2 {
            return Err("bridge fixtures did not produce two CSPs".to_string());
        }
        if script_directives[0] != script_directives[1] {
            return Err("LF and CRLF bodies produced different script-src hashes".to_string());
        }
        if script_directives[0] != expected_script_directive {
            return Err(
                "script-src directive did not contain the expected pinned and script hashes"
                    .to_string(),
            );
        }
        if csps[0] != csps[1] {
            return Err("LF and CRLF bodies produced different CSPs".to_string());
        }
        Ok(())
    }
    .await;
    shutdown_all(frames).await;
    result
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn loopback_no_token_logging_probe() {
        // check_no_token_logging spawns this test with LOGGING_PROBE_ENV set
        // to perform the capture; a direct test run exercises the same check
        // from a clean parent process.
        if env::var_os(LOGGING_PROBE_ENV).is_some() {
            if let Err(error) = run_logging_probe() {
                panic!("{error}");
            }
            return;
        }
        check_no_token_logging().expect("no-token-logging loopback check");
    }

    #[test]
    fn probe_output_scanning_detects_token_and_url_leaks() {
        let token = "probe-token-value";
        let url = "http://127.0.0.1:1234/probe-token-value";
        assert!(
            assert_probe_output_does_not_leak(
                "test card_harness::loopback ... ok",
                "warning: unrelated",
                url,
                token
            )
            .is_ok()
        );
        let stdout_leak = format!("request path {url}");
        let error = assert_probe_output_does_not_leak(&stdout_leak, "", url, token)
            .expect_err("leaked URL must be refused");
        assert!(error.contains("token URL"));
        let stderr_leak = format!("token {token}");
        let error = assert_probe_output_does_not_leak("", &stderr_leak, url, token)
            .expect_err("leaked path token must be refused");
        assert!(error.contains("path token"));
    }

    #[test]
    fn loopback_containment_checks_all_pass() {
        let outcomes = loopback_containment_checks();
        assert!(!outcomes.is_empty());
        let mut names = BTreeSet::new();
        for outcome in &outcomes {
            assert!(
                outcome.name.starts_with("containment.loopback."),
                "unexpected check name {}",
                outcome.name
            );
            assert!(
                names.insert(outcome.name),
                "duplicate check name {}",
                outcome.name
            );
            if let Err(detail) = &outcome.result {
                panic!("check {} failed: {detail}", outcome.name);
            }
        }
    }
}
