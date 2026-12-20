//! Real-binary integration tests for authenticated artifact delivery.
//!
//! Every test spawns the compiled `tessik-hub` binary against an isolated
//! temporary `TESSIK_HOME` and talks to it over raw loopback TCP.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tempfile::TempDir;
use tessik_contract::PROTOCOL_VERSION;
use tessik_hub::artifacts::ArtifactStore;
use tessik_store::Store;

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

type Header = (String, String);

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

    fn open_store(&self) -> Store {
        fs::create_dir_all(&self.home).expect("create temp home");
        Store::open(&self.home.join("hub.db")).expect("open seed store")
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
            terminate_child(&mut child);
        }
    }
}

struct ProcessOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl ProcessOutput {
    fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

#[cfg(unix)]
fn terminate_child(child: &mut Child) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    let pid = Pid::from_raw(child.id() as i32);
    let _ = kill(pid, Signal::SIGTERM);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(unix))]
fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
fn stop_hub(mut guard: HubGuard) -> ProcessOutput {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    {
        let child = guard.child.as_ref().expect("hub process present");
        let pid = Pid::from_raw(child.id() as i32);
        kill(pid, Signal::SIGTERM).expect("send SIGTERM to hub process");
    }
    let status = {
        let child = guard.child.as_mut().expect("hub process present");
        wait_child(child, EXIT_TIMEOUT)
    };
    let stdout = {
        let child = guard.child.as_mut().expect("hub process present");
        read_pipe(child.stdout.take())
    };
    let stderr = {
        let child = guard.child.as_mut().expect("hub process present");
        read_pipe(child.stderr.take())
    };
    guard.child = None;
    ProcessOutput {
        status,
        stdout,
        stderr,
    }
}

#[cfg(not(unix))]
fn stop_hub(mut guard: HubGuard) -> ProcessOutput {
    if let Some(child) = guard.child.as_mut() {
        let _ = child.kill();
    }
    let status = {
        let child = guard.child.as_mut().expect("hub process present");
        wait_child(child, EXIT_TIMEOUT)
    };
    let stdout = {
        let child = guard.child.as_mut().expect("hub process present");
        read_pipe(child.stdout.take())
    };
    let stderr = {
        let child = guard.child.as_mut().expect("hub process present");
        read_pipe(child.stderr.take())
    };
    guard.child = None;
    ProcessOutput {
        status,
        stdout,
        stderr,
    }
}

fn read_pipe<R: Read>(pipe: Option<R>) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut out);
    }
    out
}

fn wait_child(child: &mut Child, timeout: Duration) -> ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait().expect("poll child process") {
            Some(status) => return status,
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("timed out waiting for hub process to exit");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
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

fn now_ms() -> i64 {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch");
    i64::try_from(duration.as_millis()).expect("epoch ms fits i64")
}

struct HttpResponse {
    status: u16,
    headers: Vec<Header>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn headers_named(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|err| panic!("invalid JSON body {:?}: {err}", self.body_text()))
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

fn http_get(port: u16, path: &str, headers: &[Header]) -> HttpResponse {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, HTTP_TIMEOUT)
        .unwrap_or_else(|err| panic!("connect 127.0.0.1:{port}: {err}"));
    stream
        .set_read_timeout(Some(HTTP_TIMEOUT))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(HTTP_TIMEOUT))
        .expect("set write timeout");

    let mut head = format!("GET {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("Content-Length: 0\r\nConnection: close\r\n\r\n");
    stream
        .write_all(head.as_bytes())
        .unwrap_or_else(|err| panic!("write request head: {err}"));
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

    let body = if chunked {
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
        body,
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

fn base_headers(info: &HubInfo) -> Vec<Header> {
    vec![host_header(info), auth_header(info)]
}

fn header(name: &str, value: &str) -> Header {
    (name.to_string(), value.to_string())
}

fn assert_error_envelope(response: &HttpResponse, status: u16, code: &str, message: &str) {
    assert_eq!(
        response.status,
        status,
        "expected status {status}, body: {}",
        response.body_text()
    );
    let value = response.json();
    let error = value
        .get("error")
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("missing error object: {}", response.body_text()));
    assert_eq!(
        error.len(),
        4,
        "unexpected error envelope: {}",
        response.body_text()
    );
    assert_eq!(
        error.get("code"),
        Some(&json!(code)),
        "unexpected error envelope: {}",
        response.body_text()
    );
    assert_eq!(
        error.get("message"),
        Some(&json!(message)),
        "unexpected error envelope: {}",
        response.body_text()
    );
    assert_eq!(
        error.get("retryable"),
        Some(&json!(false)),
        "unexpected error envelope: {}",
        response.body_text()
    );
    let request_id = error
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("missing requestId: {}", response.body_text()));
    assert!(!request_id.is_empty(), "requestId must be non-empty");
    assert_eq!(
        response.header("content-type"),
        Some("application/json"),
        "error response must be JSON"
    );
}

fn assert_no_leak(response: &HttpResponse, home: &Path, token: &str) {
    let body = response.body_text();
    let home_text = home.to_string_lossy();
    assert!(
        !body.contains(home_text.as_ref()),
        "response leaked home path: {body}"
    );
    assert!(
        !body.contains("/artifacts/"),
        "response leaked artifact path: {body}"
    );
    assert!(
        !body.contains("hub.db"),
        "response leaked database path: {body}"
    );
    assert!(
        !body.contains(token),
        "response body leaked bootstrap token: {body}"
    );
    for (name, value) in &response.headers {
        assert!(!name.contains(token), "response header name leaked token");
        assert!(
            !value.contains(token),
            "response header {name} leaked token: {value}"
        );
    }
}

fn assert_serving_headers(response: &HttpResponse, content_type: &str, sha256: &str) {
    assert_eq!(response.header("content-type"), Some(content_type));
    assert_eq!(
        response.header("etag"),
        Some(format!("\"{sha256}\"").as_str()),
        "ETag must be the strong quoted sha256"
    );
    assert_eq!(response.header("accept-ranges"), Some("bytes"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert_eq!(
        response.headers_named("content-type").len(),
        1,
        "expected exactly one Content-Type header"
    );
}

#[test]
fn artifact_endpoint_serves_full_and_range_bytes_with_required_headers() {
    const PAYLOAD: &[u8] = b"0123456789abcdef";

    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let store = sandbox.open_store();
    let artifacts = ArtifactStore::new(home.clone(), store.clone());
    let created_at_ms = now_ms();
    let artifact = artifacts
        .put(PAYLOAD, "image/png", "shot.png", created_at_ms)
        .expect("seed artifact");
    let empty = artifacts
        .put(b"", "application/octet-stream", "empty.bin", created_at_ms)
        .expect("seed empty artifact");
    store.close_clean().expect("close seed store");

    let (guard, info) = spawn_hub(sandbox.command(), home);

    let full = http_get(
        info.port,
        &format!("/api/artifacts/{}", artifact.id),
        &base_headers(&info),
    );
    assert_eq!(full.status, 200, "full GET body: {}", full.body_text());
    assert_eq!(full.body.as_slice(), PAYLOAD);
    assert_serving_headers(&full, "image/png", &artifact.sha256);
    assert_eq!(full.header("content-length"), Some("16"));
    assert_eq!(
        full.header("content-disposition"),
        Some("attachment; filename=\"shot.png\"")
    );
    assert_eq!(full.header("content-range"), None);
    assert_no_leak(&full, home, &info.token);

    let ranges = [
        ("bytes=0-0", 0usize, 0usize),
        ("bytes=0-3", 0, 3),
        ("bytes=10-", 10, 15),
        ("bytes=-4", 12, 15),
        ("bytes=-99", 0, 15),
        ("BYTES=1-2", 1, 2),
        ("bytes=0-99", 0, 15),
    ];
    for (range, start, end) in ranges {
        let mut headers = base_headers(&info);
        headers.push(header("Range", range));
        let response = http_get(
            info.port,
            &format!("/api/artifacts/{}", artifact.id),
            &headers,
        );
        assert_eq!(
            response.status,
            206,
            "range {range} should be partial, body: {}",
            response.body_text()
        );
        assert_eq!(
            response.body.as_slice(),
            &PAYLOAD[start..=end],
            "range {range}"
        );
        assert_serving_headers(&response, "image/png", &artifact.sha256);
        assert_eq!(
            response.header("content-range"),
            Some(format!("bytes {start}-{end}/16").as_str()),
            "range {range}"
        );
        assert_eq!(
            response.header("content-length"),
            Some((end - start + 1).to_string().as_str()),
            "range {range}"
        );
        assert_eq!(
            response.header("content-disposition"),
            Some("attachment; filename=\"shot.png\"")
        );
    }

    for range in [
        "bytes=16-",
        "bytes=-0",
        "bytes=8-3",
        "bytes=0-1,4-5",
        "bytes=abc",
        "bytes=-",
        "items=0-3",
    ] {
        let mut headers = base_headers(&info);
        headers.push(header("Range", range));
        let response = http_get(
            info.port,
            &format!("/api/artifacts/{}", artifact.id),
            &headers,
        );
        assert_eq!(
            response.status,
            416,
            "range {range} should be unsatisfiable, body: {}",
            response.body_text()
        );
        assert_eq!(
            response.header("content-range"),
            Some("bytes */16"),
            "range {range} must report the total size"
        );
        assert_error_envelope(
            &response,
            416,
            "range_not_satisfiable",
            "range not satisfiable",
        );
        assert!(
            !response.body.starts_with(&PAYLOAD[..4]),
            "416 response must not carry artifact bytes"
        );
        assert_no_leak(&response, home, &info.token);
    }

    let mut duplicate_range = base_headers(&info);
    duplicate_range.push(header("Range", "bytes=0-3"));
    duplicate_range.push(header("Range", "bytes=4-7"));
    let duplicate = http_get(
        info.port,
        &format!("/api/artifacts/{}", artifact.id),
        &duplicate_range,
    );
    assert_eq!(duplicate.status, 416);
    assert_eq!(duplicate.header("content-range"), Some("bytes */16"));
    assert_error_envelope(
        &duplicate,
        416,
        "range_not_satisfiable",
        "range not satisfiable",
    );

    let empty_full = http_get(
        info.port,
        &format!("/api/artifacts/{}", empty.id),
        &base_headers(&info),
    );
    assert_eq!(empty_full.status, 200);
    assert!(empty_full.body.is_empty());
    assert_eq!(empty_full.header("content-length"), Some("0"));
    assert_eq!(
        empty_full.header("content-type"),
        Some("application/octet-stream")
    );
    assert_eq!(empty_full.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(empty_full.header("cache-control"), Some("no-store"));

    let mut empty_range_headers = base_headers(&info);
    empty_range_headers.push(header("Range", "bytes=0-"));
    let empty_range = http_get(
        info.port,
        &format!("/api/artifacts/{}", empty.id),
        &empty_range_headers,
    );
    assert_eq!(empty_range.status, 416);
    assert_eq!(empty_range.header("content-range"), Some("bytes */0"));
    assert_error_envelope(
        &empty_range,
        416,
        "range_not_satisfiable",
        "range not satisfiable",
    );

    let output = stop_hub(guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "graceful shutdown must exit 0\nstderr: {}",
        output.stderr_str()
    );
    assert!(
        !output.stdout_str().contains(&info.token) && !output.stderr_str().contains(&info.token),
        "shutdown output must not leak the bootstrap token"
    );
}

#[test]
fn artifact_endpoint_requires_auth_and_maps_missing_corrupt_and_invalid_artifacts() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let store = sandbox.open_store();
    let artifacts = ArtifactStore::new(home.clone(), store.clone());
    let created_at_ms = now_ms();

    let good = artifacts
        .put(b"good payload", "text/plain", "report.txt", created_at_ms)
        .expect("seed good artifact");
    let corrupt = artifacts
        .put(
            b"corrupt payload",
            "text/plain",
            "corrupt.txt",
            created_at_ms,
        )
        .expect("seed corrupt artifact");
    let missing_blob = artifacts
        .put(
            b"missing blob payload",
            "text/plain",
            "missing.txt",
            created_at_ms,
        )
        .expect("seed missing-blob artifact");
    let bad_content_type = artifacts
        .put(
            b"bad content type payload",
            "text/plain\r\nX-Injected: yes",
            "bad.txt",
            created_at_ms,
        )
        .expect("seed bad content type artifact");
    let bad_filename = artifacts
        .put(
            b"bad filename payload",
            "text/plain",
            "evil\r\nX-Injected: yes.txt",
            created_at_ms,
        )
        .expect("seed bad filename artifact");

    fs::write(artifacts.blob_path(&corrupt.sha256), b"tampered").expect("tamper blob");
    fs::remove_file(artifacts.blob_path(&missing_blob.sha256)).expect("remove blob");
    store.close_clean().expect("close seed store");

    let (guard, info) = spawn_hub(sandbox.command(), home);

    let unauthenticated = http_get(
        info.port,
        &format!("/api/artifacts/{}", good.id),
        &[host_header(&info)],
    );
    assert_error_envelope(&unauthenticated, 401, "unauthorized", "unauthorized");
    assert_no_leak(&unauthenticated, home, &info.token);

    let wrong_token = http_get(
        info.port,
        &format!("/api/artifacts/{}", good.id),
        &[
            host_header(&info),
            header("Authorization", "Bearer wrong-token"),
        ],
    );
    assert_error_envelope(&wrong_token, 401, "unauthorized", "unauthorized");

    let invalid_host = http_get(
        info.port,
        &format!("/api/artifacts/{}", good.id),
        &[header("Host", "example.com"), auth_header(&info)],
    );
    assert_error_envelope(&invalid_host, 403, "forbidden", "invalid host");

    let invalid_origin = http_get(
        info.port,
        &format!("/api/artifacts/{}", good.id),
        &[
            host_header(&info),
            auth_header(&info),
            header("Origin", "http://evil.example"),
        ],
    );
    assert_error_envelope(&invalid_origin, 403, "forbidden", "invalid origin");

    let incompatible = http_get(
        info.port,
        &format!("/api/artifacts/{}", good.id),
        &[
            host_header(&info),
            auth_header(&info),
            header("X-Tessik-Protocol-Version", "2.0.0"),
        ],
    );
    assert_error_envelope(
        &incompatible,
        426,
        "protocol_incompatible",
        &format!("protocol version incompatible; Hub protocol version is {PROTOCOL_VERSION}"),
    );

    let missing_metadata_id = "0190d8f0-0000-7000-8000-000000000000";
    let missing_metadata = http_get(
        info.port,
        &format!("/api/artifacts/{missing_metadata_id}"),
        &base_headers(&info),
    );
    assert_error_envelope(&missing_metadata, 404, "not_found", "not found");
    assert_no_leak(&missing_metadata, home, &info.token);

    for invalid_id in ["not%20valid", "..%2F..%2Fetc%2Fpasswd", "bad..id"] {
        let response = http_get(
            info.port,
            &format!("/api/artifacts/{invalid_id}"),
            &base_headers(&info),
        );
        assert_error_envelope(&response, 404, "not_found", "not found");
        assert_no_leak(&response, home, &info.token);
    }

    let corrupt_response = http_get(
        info.port,
        &format!("/api/artifacts/{}", corrupt.id),
        &base_headers(&info),
    );
    assert_error_envelope(&corrupt_response, 500, "internal", "internal error");
    assert!(
        !corrupt_response.body_text().contains(&corrupt.sha256),
        "corrupt response must not leak the digest"
    );
    assert_no_leak(&corrupt_response, home, &info.token);

    let missing_blob_response = http_get(
        info.port,
        &format!("/api/artifacts/{}", missing_blob.id),
        &base_headers(&info),
    );
    assert_error_envelope(&missing_blob_response, 404, "not_found", "not found");
    assert_no_leak(&missing_blob_response, home, &info.token);

    let bad_content_type_response = http_get(
        info.port,
        &format!("/api/artifacts/{}", bad_content_type.id),
        &base_headers(&info),
    );
    assert_error_envelope(
        &bad_content_type_response,
        500,
        "internal",
        "internal error",
    );
    assert!(
        bad_content_type_response.header("x-injected").is_none(),
        "unsafe stored media type must not inject headers"
    );
    assert_no_leak(&bad_content_type_response, home, &info.token);

    let bad_filename_response = http_get(
        info.port,
        &format!("/api/artifacts/{}", bad_filename.id),
        &base_headers(&info),
    );
    assert_eq!(
        bad_filename_response.status,
        200,
        "sanitized filename must still serve, body: {}",
        bad_filename_response.body_text()
    );
    assert_eq!(
        bad_filename_response.body.as_slice(),
        b"bad filename payload"
    );
    assert!(
        bad_filename_response.header("x-injected").is_none(),
        "unsafe stored filename must not inject headers"
    );
    let disposition = bad_filename_response
        .header("content-disposition")
        .expect("Content-Disposition header");
    assert!(disposition.starts_with("attachment; filename=\""));
    assert!(disposition.ends_with('"'));
    assert!(!disposition.contains('\r') && !disposition.contains('\n'));
    assert_eq!(
        bad_filename_response
            .headers_named("content-disposition")
            .len(),
        1
    );
    assert_serving_headers(&bad_filename_response, "text/plain", &bad_filename.sha256);
    assert_no_leak(&bad_filename_response, home, &info.token);

    let good_response = http_get(
        info.port,
        &format!("/api/artifacts/{}", good.id),
        &base_headers(&info),
    );
    assert_eq!(good_response.status, 200);
    assert_eq!(good_response.body.as_slice(), b"good payload");
    assert_eq!(
        good_response.header("content-disposition"),
        Some("attachment; filename=\"report.txt\"")
    );
    assert_serving_headers(&good_response, "text/plain", &good.sha256);

    let output = stop_hub(guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "graceful shutdown must exit 0\nstderr: {}",
        output.stderr_str()
    );
}
