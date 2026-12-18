//! Real-binary integration tests for HTTP protocol-major negotiation.
//!
//! Every test spawns the compiled `tessik-hub` binary against an isolated
//! temporary `TESSIK_HOME` and talks to it over raw loopback TCP.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;
use tessik_contract::{
    ErrorCode, ErrorEnvelope, MetaResponse, PROTOCOL_VERSION, PROTOCOL_VERSION_HEADER, Snapshot,
};

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

type Header = (String, String);
type HeaderList = Vec<Header>;

/// Serializes real-binary tests within this test binary.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

struct Sandbox {
    _dir: TempDir,
    home: PathBuf,
    fake_home: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("create tempdir");
        let home = dir.path().join("home");
        let fake_home = dir.path().join("fake-home");
        Self {
            _dir: dir,
            home,
            fake_home,
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        for var in [
            "TESSIK_HUB_NAME",
            "TESSIK_PORT",
            "TESSIK_DEV_ORIGIN",
            "XDG_DATA_HOME",
            "LOCALAPPDATA",
        ] {
            cmd.env_remove(var);
        }
        cmd.env_remove("TESSIK_HOME");
        cmd.env("TESSIK_HOME", &self.home);
        cmd.env("HOME", &self.fake_home);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd
    }
}

#[derive(Debug, Clone)]
struct HubInfo {
    token: String,
    port: u16,
}

struct HubGuard {
    child: Option<Child>,
}

impl Drop for HubGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn read_pipe<R: Read>(pipe: Option<R>) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut out);
    }
    out
}

fn parse_hub_info(bytes: &[u8]) -> Result<HubInfo, String> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|err| format!("invalid hub.json JSON: {err}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "hub.json is not a JSON object".to_string())?;
    if object.len() != 2 || !object.contains_key("baseUrl") || !object.contains_key("token") {
        return Err(format!(
            "hub.json must have exactly baseUrl and token, got keys {:?}",
            object.keys().collect::<Vec<_>>()
        ));
    }
    let base_url = object
        .get("baseUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| "hub.json baseUrl is not a string".to_string())?;
    let token = object
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| "hub.json token is not a string".to_string())?
        .to_string();
    let port_text = base_url
        .strip_prefix("http://127.0.0.1:")
        .ok_or_else(|| format!("baseUrl must be http://127.0.0.1:<port>, got {base_url}"))?;
    let port: u16 = port_text
        .parse()
        .map_err(|_| format!("baseUrl has an invalid port: {base_url}"))?;
    if port == 0 {
        return Err("baseUrl must report the actual bound port, not 0".to_string());
    }
    Ok(HubInfo { token, port })
}

fn wait_for_hub_info(child: &mut Child, home: &Path) -> HubInfo {
    let path = home.join("hub.json");
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        let last_problem = match fs::read(&path) {
            Ok(bytes) => match parse_hub_info(&bytes) {
                Ok(info) => return info,
                Err(problem) => Some(problem),
            },
            Err(err) => Some(format!("reading {}: {err}", path.display())),
        };

        if let Some(status) = child.try_wait().expect("poll hub process") {
            let stderr = read_pipe(child.stderr.take());
            let stdout = read_pipe(child.stdout.take());
            panic!(
                "hub exited before writing hub.json: {status}\nstderr: {}\nstdout: {}",
                String::from_utf8_lossy(&stderr),
                String::from_utf8_lossy(&stdout)
            );
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let problem = last_problem
                .as_deref()
                .unwrap_or("hub.json not created yet");
            panic!("timed out waiting for hub.json ({problem})");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_until_serving(child: &mut Child, info: &HubInfo) {
    let addr = SocketAddr::from(([127, 0, 0, 1], info.port));
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Ok(stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(200)) {
            drop(stream);
            return;
        }
        if let Some(status) = child.try_wait().expect("poll hub process") {
            let stderr = read_pipe(child.stderr.take());
            let stdout = read_pipe(child.stdout.take());
            panic!(
                "hub exited before serving on port {}: {status}\nstderr: {}\nstdout: {}",
                info.port,
                String::from_utf8_lossy(&stderr),
                String::from_utf8_lossy(&stdout)
            );
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("timed out waiting for hub to listen on port {}", info.port);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn spawn_hub(mut cmd: Command, home: &Path) -> (HubGuard, HubInfo) {
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|err| panic!("spawn {BIN}: {err}"));
    let info = wait_for_hub_info(&mut child, home);
    wait_until_serving(&mut child, &info);
    (HubGuard { child: Some(child) }, info)
}

struct HttpResponse {
    status: u16,
    headers: HeaderList,
    body: Vec<u8>,
}

impl HttpResponse {
    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|err| panic!("response is not JSON: {err}: {}", self.body_text()))
    }

    fn assert_safe_headers(&self) {
        for (name, value) in &self.headers {
            let lower = name.to_ascii_lowercase();
            assert!(
                !lower.starts_with("access-control-"),
                "unexpected CORS header {name}: {value}"
            );
            assert_ne!(
                lower, "set-cookie",
                "unexpected cookie header {name}: {value}"
            );
        }
    }
}

fn read_chunked<R: BufRead>(reader: &mut R) -> Vec<u8> {
    let mut body = Vec::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("read chunk size line");
        assert!(read > 0, "unexpected EOF reading chunk size");
        let size_text = line.trim().split(';').next().unwrap_or("");
        let size = usize::from_str_radix(size_text, 16)
            .unwrap_or_else(|err| panic!("invalid chunk size {line:?}: {err}"));
        if size == 0 {
            loop {
                let mut trailer = String::new();
                let read = reader.read_line(&mut trailer).expect("read chunk trailer");
                if read == 0 || trailer == "\r\n" || trailer == "\n" {
                    break;
                }
            }
            break;
        }
        let start = body.len();
        body.resize(start + size, 0);
        reader
            .read_exact(&mut body[start..])
            .expect("read chunk body");
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf).expect("read chunk terminator");
    }
    body
}

fn http_request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[Header],
    body: &[u8],
) -> HttpResponse {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, HTTP_TIMEOUT)
        .unwrap_or_else(|err| panic!("connect 127.0.0.1:{port}: {err}"));
    stream
        .set_read_timeout(Some(HTTP_TIMEOUT))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(HTTP_TIMEOUT))
        .expect("set write timeout");

    let mut head = format!("{method} {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    head.push_str("Connection: close\r\n\r\n");
    stream
        .write_all(head.as_bytes())
        .unwrap_or_else(|err| panic!("write request head: {err}"));
    if !body.is_empty() {
        stream
            .write_all(body)
            .unwrap_or_else(|err| panic!("write request body: {err}"));
    }
    stream.flush().expect("flush request");

    let mut reader = BufReader::new(stream);
    let mut response_head = Vec::new();
    loop {
        let mut line = Vec::new();
        let read = reader
            .read_until(b'\n', &mut line)
            .unwrap_or_else(|err| panic!("read response headers: {err}"));
        assert!(read > 0, "connection closed before response headers");
        response_head.extend_from_slice(&line);
        if response_head.ends_with(b"\r\n\r\n") {
            break;
        }
        assert!(
            response_head.len() < 64 * 1024,
            "response headers too large"
        );
    }

    let head_text = String::from_utf8(response_head).expect("response headers utf8");
    let mut lines = head_text.split("\r\n");
    let status_line = lines.next().expect("status line");
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    assert!(
        version.starts_with("HTTP/1."),
        "unexpected HTTP version in {status_line:?}"
    );
    let status: u16 = parts
        .next()
        .expect("status code")
        .parse()
        .unwrap_or_else(|err| panic!("invalid status line {status_line:?}: {err}"));

    let mut response_headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .unwrap_or_else(|| panic!("malformed response header {line:?}"));
        response_headers.push((name.trim().to_string(), value.trim().to_string()));
    }

    let chunked = response_headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("transfer-encoding")
            && value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
    });
    let content_length = response_headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map(|(_, value)| {
            value
                .parse::<usize>()
                .unwrap_or_else(|err| panic!("invalid content-length {value:?}: {err}"))
        });

    let response_body = if chunked {
        read_chunked(&mut reader)
    } else if let Some(length) = content_length {
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).expect("read response body");
        body
    } else {
        let mut body = Vec::new();
        reader.read_to_end(&mut body).expect("read response to EOF");
        body
    };

    HttpResponse {
        status,
        headers: response_headers,
        body: response_body,
    }
}

fn host_header(info: &HubInfo) -> Header {
    ("Host".to_string(), format!("127.0.0.1:{}", info.port))
}

fn auth_header(info: &HubInfo) -> Header {
    (
        "Authorization".to_string(),
        format!("Bearer {}", info.token),
    )
}

fn header(name: &str, value: &str) -> Header {
    (name.to_string(), value.to_string())
}

fn assert_protocol_incompatible(response: &HttpResponse, context: &str) {
    assert_eq!(
        response.status,
        426,
        "expected 426 for {context}, body: {}",
        response.body_text()
    );
    let envelope: ErrorEnvelope =
        serde_json::from_slice(&response.body).expect("ErrorEnvelope contract decode");
    assert_eq!(
        envelope.error.code,
        ErrorCode::ProtocolIncompatible,
        "{context}: unexpected error code"
    );
    assert!(
        envelope.error.message.contains(PROTOCOL_VERSION),
        "{context}: message must include Hub protocol version: {}",
        envelope.error.message
    );
    let request_id = envelope
        .error
        .request_id
        .as_deref()
        .unwrap_or_else(|| panic!("{context}: missing requestId"));
    assert!(
        !request_id.is_empty(),
        "{context}: requestId must be non-empty"
    );
    assert!(!envelope.error.retryable, "{context}");

    let value = response.json();
    assert_eq!(
        value["error"]["code"],
        "protocol_incompatible",
        "{context}: unexpected error envelope: {}",
        response.body_text()
    );
    assert_eq!(
        value["error"]["message"].as_str(),
        Some(envelope.error.message.as_str()),
        "{context}: unexpected error envelope: {}",
        response.body_text()
    );
    assert_eq!(
        value["error"]["requestId"].as_str(),
        Some(request_id),
        "{context}: unexpected requestId: {}",
        response.body_text()
    );
    assert_eq!(
        value["error"].as_object().map(|object| object.len()),
        Some(4),
        "{context}: standard error envelope must carry code, message, requestId, retryable: {}",
        response.body_text()
    );
    response.assert_safe_headers();
}

#[test]
fn http_incompatible_or_malformed_protocol_header_returns_426_with_hub_version() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (_guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    for version in ["2.0.0", "0.9.9", "not-a-version", "1.0", "1.0.0.0", ""] {
        let mut headers = vec![host_header(&info)];
        headers.push(header(PROTOCOL_VERSION_HEADER, version));
        let response = http_request(info.port, "GET", "/api/meta", &headers, &[]);
        let context = format!("version {version:?}");
        assert_protocol_incompatible(&response, &context);
    }

    let duplicate_headers = vec![
        host_header(&info),
        header(PROTOCOL_VERSION_HEADER, "1.0.0"),
        header(PROTOCOL_VERSION_HEADER, "1.0.0"),
    ];
    let response = http_request(info.port, "GET", "/api/meta", &duplicate_headers, &[]);
    assert_protocol_incompatible(&response, "duplicate version headers");

    // Refusal is enforced before auth on protected API routes.
    let unauthenticated_headers =
        vec![host_header(&info), header(PROTOCOL_VERSION_HEADER, "2.0.0")];
    let response = http_request(
        info.port,
        "GET",
        "/api/snapshot",
        &unauthenticated_headers,
        &[],
    );
    assert_protocol_incompatible(&response, "incompatible version without auth");
}

#[test]
fn http_same_major_and_absent_protocol_header_succeed() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (_guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    for version in [None, Some("1.0.0"), Some("1.9.9")] {
        let mut headers = vec![host_header(&info)];
        if let Some(version) = version {
            headers.push(header(PROTOCOL_VERSION_HEADER, version));
        }

        let meta = http_request(info.port, "GET", "/api/meta", &headers, &[]);
        assert_eq!(
            meta.status,
            200,
            "version {version:?}: expected 200 from /api/meta, body: {}",
            meta.body_text()
        );
        meta.assert_safe_headers();
        let meta: MetaResponse =
            serde_json::from_slice(&meta.body).expect("MetaResponse contract decode");
        assert_eq!(meta.protocol_version, PROTOCOL_VERSION);

        let mut snapshot_headers = headers.clone();
        snapshot_headers.push(auth_header(&info));
        let snapshot = http_request(info.port, "GET", "/api/snapshot", &snapshot_headers, &[]);
        assert_eq!(
            snapshot.status,
            200,
            "version {version:?}: expected 200 from /api/snapshot, body: {}",
            snapshot.body_text()
        );
        snapshot.assert_safe_headers();
        let snapshot: Snapshot =
            serde_json::from_slice(&snapshot.body).expect("Snapshot contract decode");
        assert_eq!(snapshot.protocol_version, PROTOCOL_VERSION);
    }
}
