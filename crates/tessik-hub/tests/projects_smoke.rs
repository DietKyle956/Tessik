//! Real-binary integration test for the Project surface (TES-91).
//!
//! Spawns the compiled `tessik-hub` binary against an isolated temporary
//! `TESSIK_HOME` and talks to it over raw loopback TCP using exact wire JSON:
//! the startup Personal seed, authenticated project reads, the four Project
//! commands, receipt semantics, and the typed refusal surface including the
//! personal-project lock.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[cfg(unix)]
use nix::sys::signal::Signal;
use serde_json::{Value, json};
use tempfile::TempDir;
use tessik_contract::{AutonomyLevel, ProjectKind, ProjectsResponse};

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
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
            "TESSIK_TEST_KEYCHAIN_UNAVAILABLE",
            "XDG_DATA_HOME",
            "LOCALAPPDATA",
        ] {
            cmd.env_remove(var);
        }
        cmd.env_remove("TESSIK_HOME");
        cmd.env("TESSIK_HOME", &self.home);
        cmd.env("HOME", &self.fake_home);
        cmd.env("TESSIK_TEST_KEYCHAIN_UNAVAILABLE", "1");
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

impl HubGuard {
    #[cfg(unix)]
    fn pid(&self) -> u32 {
        self.child
            .as_ref()
            .expect("hub process already collected")
            .id()
    }

    fn stop(mut self, timeout: Duration) -> ProcessOutput {
        let status = {
            let child = self.child.as_mut().expect("hub process already collected");
            wait_child(child, timeout)
        };
        let stderr = read_pipe(self.child.as_mut().and_then(|child| child.stderr.take()));
        let _ = read_pipe(self.child.as_mut().and_then(|child| child.stdout.take()));
        self.child = None;
        ProcessOutput { status, stderr }
    }
}

impl Drop for HubGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct ProcessOutput {
    status: ExitStatus,
    stderr: Vec<u8>,
}

impl ProcessOutput {
    fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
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

fn wait_for_hub_info(child: &mut Child, home: &Path, previous: Option<&[u8]>) -> HubInfo {
    let path = home.join("hub.json");
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        let last_problem = match fs::read(&path) {
            Ok(bytes) => {
                if previous == Some(bytes.as_slice()) {
                    Some(String::from("hub.json still has previous start's contents"))
                } else {
                    match parse_hub_info(&bytes) {
                        Ok(info) => return info,
                        Err(problem) => Some(problem),
                    }
                }
            }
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
    let previous = fs::read(home.join("hub.json")).ok();
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|err| panic!("spawn {BIN}: {err}"));
    let info = wait_for_hub_info(&mut child, home, previous.as_deref());
    wait_until_serving(&mut child, &info);
    (HubGuard { child: Some(child) }, info)
}

#[cfg(unix)]
fn shutdown_process(guard: HubGuard) -> ProcessOutput {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    let pid = Pid::from_raw(guard.pid() as i32);
    kill(pid, Signal::SIGTERM).expect("send SIGTERM to hub process");
    guard.stop(EXIT_TIMEOUT)
}

#[cfg(not(unix))]
fn shutdown_process(mut guard: HubGuard) -> ProcessOutput {
    if let Some(child) = guard.child.as_mut() {
        let _ = child.kill();
    }
    guard.stop(EXIT_TIMEOUT)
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

    fn assert_no_secret(&self, token: &str) {
        assert!(
            !self.body_text().contains(token),
            "response body leaked token: {}",
            self.body_text()
        );
        for (name, value) in &self.headers {
            assert!(!name.contains(token), "response header name leaked token");
            assert!(
                !value.contains(token),
                "response header {name} leaked token: {value}"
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

fn base_headers(info: &HubInfo) -> HeaderList {
    vec![host_header(info), auth_header(info)]
}

fn json_headers(info: &HubInfo) -> HeaderList {
    vec![
        host_header(info),
        auth_header(info),
        header("Content-Type", "application/json"),
    ]
}

fn assert_keys(value: &Value, expected: &[&str]) {
    let object = value.as_object().expect("expected a JSON object");
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        expected,
        "unexpected JSON keys in {}",
        serde_json::to_string(value).unwrap_or_default()
    );
}

fn assert_uuid_shape(value: &str, context: &str) {
    assert_eq!(value.len(), 36, "{context} must be a UUID string: {value}");
    assert!(
        value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-'),
        "{context} must be hex and hyphens: {value}"
    );
    assert_eq!(
        value.bytes().filter(|byte| *byte == b'-').count(),
        4,
        "{context} must have four hyphens: {value}"
    );
}

fn assert_valid_rfc3339_utc(value: &str, context: &str) {
    let bytes = value.as_bytes();
    assert!(
        bytes.len() >= 20,
        "{context} is too short for RFC3339: {value:?}"
    );
    let expected_separators = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    for (index, expected) in expected_separators {
        assert_eq!(
            bytes[index], expected,
            "{context} has wrong separator at byte {index}: {value:?}"
        );
    }
    for range in [0..4, 5..7, 8..10, 11..13, 14..16, 17..19] {
        assert!(
            bytes[range.clone()]
                .iter()
                .all(|byte| byte.is_ascii_digit()),
            "{context} has non-digit in bytes {range:?}: {value:?}"
        );
    }
    let rest = &value[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction
            .strip_suffix('Z')
            .unwrap_or_else(|| panic!("{context} must be UTC with trailing Z: {value:?}"));
        assert!(
            (1..=9).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit()),
            "{context} has invalid fractional seconds: {value:?}"
        );
    } else {
        assert_eq!(
            rest, "Z",
            "{context} must be UTC with trailing Z: {value:?}"
        );
    }
}

/// The Project wire shape exposed by reads and command results; nullable
/// entity fields encode as explicit `null`.
const PROJECT_KEYS: [&str; 10] = [
    "autonomy",
    "createdAt",
    "curvedBaseUrl",
    "curvedProjectKey",
    "defaultRepoId",
    "id",
    "key",
    "kind",
    "name",
    "updatedAt",
];

fn assert_project_value(
    value: &Value,
    expected_key: &str,
    expected_name: &str,
    expected_kind: ProjectKind,
    expected_autonomy: AutonomyLevel,
    context: &str,
) -> String {
    assert_keys(value, &PROJECT_KEYS);
    let id = value["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{context} id must be a string"));
    assert_uuid_shape(id, &format!("{context} id"));
    assert_eq!(value["key"], json!(expected_key));
    assert_eq!(value["name"], json!(expected_name));
    assert_eq!(value["kind"], json!(expected_kind.as_str()));
    assert_eq!(value["autonomy"], json!(expected_autonomy.as_str()));
    assert_eq!(value["defaultRepoId"], Value::Null);
    assert_eq!(value["curvedBaseUrl"], Value::Null);
    assert_eq!(value["curvedProjectKey"], Value::Null);
    assert_valid_rfc3339_utc(
        value["createdAt"]
            .as_str()
            .unwrap_or_else(|| panic!("{context} createdAt must be a string")),
        &format!("{context} createdAt"),
    );
    assert_valid_rfc3339_utc(
        value["updatedAt"]
            .as_str()
            .unwrap_or_else(|| panic!("{context} updatedAt must be a string")),
        &format!("{context} updatedAt"),
    );
    id.to_string()
}

fn assert_snapshot_project_value(
    value: &Value,
    expected_key: &str,
    expected_name: &str,
    expected_kind: ProjectKind,
    expected_autonomy: AutonomyLevel,
    context: &str,
) -> String {
    let mut project_keys = PROJECT_KEYS.to_vec();
    project_keys.push("repositories");
    project_keys.sort_unstable();
    assert_keys(value, &project_keys);
    assert_eq!(
        value["repositories"],
        json!([]),
        "{context} has no Repository summaries on a fresh Hub"
    );
    let mut without_repositories = value.clone();
    without_repositories
        .as_object_mut()
        .expect("snapshot project object")
        .remove("repositories");
    assert_project_value(
        &without_repositories,
        expected_key,
        expected_name,
        expected_kind,
        expected_autonomy,
        context,
    )
}

fn fetch_projects(info: &HubInfo) -> Value {
    let response = http_request(info.port, "GET", "/api/projects", &base_headers(info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/projects, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    response.json()
}

fn fetch_project(info: &HubInfo, project_id: &str) -> HttpResponse {
    let path = format!("/api/projects/{project_id}");
    let response = http_request(info.port, "GET", &path, &base_headers(info), &[]);
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    response
}

fn fetch_events(info: &HubInfo) -> Vec<Value> {
    let response = http_request(
        info.port,
        "GET",
        "/api/events?afterSeq=0",
        &base_headers(info),
        &[],
    );
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/events, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    let value = response.json();
    value["events"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| panic!("events must be an array: {}", response.body_text()))
}

fn post_command(info: &HubInfo, body: &str) -> HttpResponse {
    let response = http_request(
        info.port,
        "POST",
        "/api/commands",
        &json_headers(info),
        body.as_bytes(),
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    response
}

fn command_body(command_id: &str, command: &Value) -> String {
    json!({
        "commandId": command_id,
        "command": command,
    })
    .to_string()
}

fn create_project_command(
    command_id: &str,
    key: &str,
    name: &str,
    autonomy: Option<&str>,
) -> String {
    let mut content = json!({ "key": key, "name": name });
    if let Some(autonomy) = autonomy {
        content["autonomy"] = json!(autonomy);
    }
    command_body(
        command_id,
        &json!({ "type": "create_project", "content": content }),
    )
}

fn update_project_command(
    command_id: &str,
    project_id: &str,
    name: Option<&str>,
    autonomy: Option<&str>,
) -> String {
    let mut content = json!({ "projectId": project_id });
    if let Some(name) = name {
        content["name"] = json!(name);
    }
    if let Some(autonomy) = autonomy {
        content["autonomy"] = json!(autonomy);
    }
    command_body(
        command_id,
        &json!({ "type": "update_project", "content": content }),
    )
}

fn set_curved_binding_command(
    command_id: &str,
    project_id: &str,
    curved_base_url: &str,
    curved_project_key: &str,
) -> String {
    command_body(
        command_id,
        &json!({
            "type": "set_project_curved_binding",
            "content": {
                "projectId": project_id,
                "curvedBaseUrl": curved_base_url,
                "curvedProjectKey": curved_project_key,
            }
        }),
    )
}

fn clear_curved_binding_command(command_id: &str, project_id: &str) -> String {
    command_body(
        command_id,
        &json!({
            "type": "clear_project_curved_binding",
            "content": { "projectId": project_id }
        }),
    )
}

/// Asserts a sanitized error envelope: exact code/message, `retryable: false`,
/// a correlation requestId, and optional safe structured field details only.
fn assert_error_envelope(
    response: &HttpResponse,
    expected_status: u16,
    expected_code: &str,
    expected_message: &str,
    expected_field: Option<&str>,
    token: &str,
) {
    assert_eq!(
        response.status,
        expected_status,
        "expected status {expected_status}, body: {}",
        response.body_text()
    );
    let value = response.json();
    response.assert_no_secret(token);
    assert_keys(&value, &["error"]);
    let error = &value["error"];
    let mut error_keys = vec!["code", "message", "requestId", "retryable"];
    if expected_field.is_some() {
        error_keys.push("details");
    }
    error_keys.sort_unstable();
    assert_keys(error, &error_keys);
    assert_eq!(error["code"], json!(expected_code));
    assert_eq!(error["message"], json!(expected_message));
    assert_eq!(error["retryable"], json!(false));
    assert!(
        error["requestId"].as_str().is_some_and(|id| !id.is_empty()),
        "error must carry a correlation requestId"
    );
    match expected_field {
        Some(field) => {
            assert_keys(&error["details"], &["field"]);
            assert_eq!(error["details"]["field"], json!(field));
        }
        None => {
            assert!(
                error.get("details").is_none(),
                "unused refusals must omit details entirely: {}",
                response.body_text()
            );
        }
    }
}

fn assert_project_created_event(event: &Value, expected_seq: u64, project_id: &str) {
    assert_keys(
        event,
        &["actor", "createdAt", "payload", "refs", "seq", "type"],
    );
    assert_eq!(event["seq"], json!(expected_seq));
    assert_eq!(event["type"], json!("project_created"));
    assert_eq!(event["actor"], json!({ "kind": "host" }));
    assert_valid_rfc3339_utc(
        event["createdAt"]
            .as_str()
            .expect("createdAt must be a string"),
        "event createdAt",
    );
    assert_keys(
        &event["refs"],
        &["cardId", "droneId", "projectId", "sessionId", "taskId"],
    );
    assert_eq!(event["refs"]["projectId"], json!(project_id));
    assert_eq!(event["refs"]["taskId"], Value::Null);
    assert_eq!(event["refs"]["droneId"], Value::Null);
    assert_eq!(event["refs"]["cardId"], Value::Null);
    assert_eq!(event["refs"]["sessionId"], Value::Null);
}

fn assert_personal_seed_project(info: &HubInfo) -> String {
    let body = fetch_projects(info);
    assert_keys(&body, &["projects"]);
    let projects = body["projects"].as_array().expect("projects array");
    assert_eq!(projects.len(), 1, "fresh Hub seeds exactly one Project");
    let id = assert_project_value(
        &projects[0],
        "PERSONAL",
        "Personal",
        ProjectKind::Personal,
        AutonomyLevel::LocalMerge,
        "seeded personal project",
    );

    // The typed read endpoint decodes the same facts through the contract.
    let decoded: ProjectsResponse =
        serde_json::from_value(body).expect("ProjectsResponse contract decode");
    assert_eq!(decoded.projects.len(), 1);
    assert_eq!(decoded.projects[0].key, "PERSONAL");
    assert_eq!(decoded.projects[0].name, "Personal");
    assert_eq!(decoded.projects[0].kind, ProjectKind::Personal);
    assert_eq!(decoded.projects[0].autonomy, AutonomyLevel::LocalMerge);
    assert_eq!(decoded.projects[0].default_repo_id, None);
    assert_eq!(decoded.projects[0].curved_base_url, None);
    assert_eq!(decoded.projects[0].curved_project_key, None);
    id
}

#[test]
fn fresh_boot_seeds_personal_project_exactly_once_across_restarts() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let home = sandbox.home.as_path();

    let personal_id = assert_personal_seed_project(&info);

    // Show by id returns the identical row; unknown ids stay uniform not_found.
    let detail = fetch_project(&info, &personal_id);
    assert_eq!(detail.status, 200, "body: {}", detail.body_text());
    assert_keys(&detail.json(), &PROJECT_KEYS);
    assert_eq!(detail.json()["id"], json!(personal_id));

    let missing = "0190d8f0-0000-7000-8000-000000000abc";
    let missing_response = fetch_project(&info, missing);
    assert_error_envelope(
        &missing_response,
        404,
        "not_found",
        "not found",
        None,
        &info.token,
    );

    // The routes are authenticated like every other Record route.
    let unauthenticated = http_request(
        info.port,
        "GET",
        "/api/projects",
        &[host_header(&info)],
        &[],
    );
    assert_error_envelope(
        &unauthenticated,
        401,
        "unauthorized",
        "unauthorized",
        None,
        &info.token,
    );

    // Known paths reject other methods uniformly.
    let wrong_method = http_request(
        info.port,
        "POST",
        "/api/projects",
        &json_headers(&info),
        b"{}",
    );
    assert_error_envelope(
        &wrong_method,
        400,
        "invalid_command",
        "method not allowed",
        None,
        &info.token,
    );

    // The authenticated snapshot carries the Project facts without secrets.
    let snapshot = http_request(info.port, "GET", "/api/snapshot", &base_headers(&info), &[]);
    assert_eq!(snapshot.status, 200);
    snapshot.assert_no_secret(&info.token);
    let snapshot_value = snapshot.json();
    assert_eq!(snapshot_value["seq"], json!(1));
    let snapshot_projects = snapshot_value["projects"]
        .as_array()
        .expect("snapshot projects array");
    assert_eq!(snapshot_projects.len(), 1);
    assert_snapshot_project_value(
        &snapshot_projects[0],
        "PERSONAL",
        "Personal",
        ProjectKind::Personal,
        AutonomyLevel::LocalMerge,
        "snapshot personal project",
    );

    // Exactly one durable host event marks the seed, referencing the row.
    let events = fetch_events(&info);
    assert_eq!(events.len(), 1);
    assert_project_created_event(&events[0], 1, &personal_id);
    assert_keys(&events[0]["payload"], &["autonomy", "key", "kind", "name"]);
    assert_eq!(events[0]["payload"]["key"], json!("PERSONAL"));
    assert_eq!(events[0]["payload"]["name"], json!("Personal"));
    assert_eq!(events[0]["payload"]["kind"], json!("personal"));
    assert_eq!(events[0]["payload"]["autonomy"], json!("local_merge"));

    // A clean restart neither duplicates nor re-emits the seed.
    let output = shutdown_process(guard);
    #[cfg(unix)]
    assert_eq!(
        output.status.code(),
        Some(0),
        "clean SIGTERM shutdown must exit 0\nstderr: {}",
        output.stderr_str()
    );
    #[cfg(not(unix))]
    // The non-unix shutdown path force-terminates the process, so it must
    // never report success; asserting this also keeps the captured status and
    // stderr diagnostic paths live on every platform.
    assert!(
        !output.status.success(),
        "force-terminated hub must not exit successfully\nstderr: {}",
        output.stderr_str()
    );

    let (_restarted_guard, restarted) = spawn_hub(sandbox.command(), home);
    assert_ne!(restarted.token, info.token, "token must rotate on restart");
    let restarted_id = assert_personal_seed_project(&restarted);
    assert_eq!(restarted_id, personal_id, "seed must not duplicate");
    let events = fetch_events(&restarted);
    assert_eq!(events.len(), 1, "restart must not re-emit the seed event");
    assert_project_created_event(&events[0], 1, &personal_id);
    let snapshot = http_request(
        restarted.port,
        "GET",
        "/api/snapshot",
        &base_headers(&restarted),
        &[],
    );
    assert_eq!(snapshot.json()["seq"], json!(1));
}

#[test]
fn create_update_commands_commit_receipts_events_and_replay() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (_guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let personal_id = assert_personal_seed_project(&info);

    // Create a standard Project without autonomy: the default is open_pr.
    let create_id = "0190d8f0-0000-7000-8000-000000000a01";
    let create_body = create_project_command(create_id, "ACME", "Acme", None);
    let created = post_command(&info, &create_body);
    assert_eq!(created.status, 200, "body: {}", created.body_text());
    let created_value = created.json();
    assert_keys(&created_value, &["commandId", "result"]);
    assert_eq!(created_value["commandId"], json!(create_id));
    assert_keys(&created_value["result"], &["content", "type"]);
    assert_eq!(created_value["result"]["type"], json!("project_created"));
    let acme_id = assert_project_value(
        &created_value["result"]["content"],
        "ACME",
        "Acme",
        ProjectKind::Standard,
        AutonomyLevel::OpenPr,
        "created project result",
    );
    assert_ne!(acme_id, personal_id);

    // List shows both Projects ordered by the store (creation time, then id).
    let listed = fetch_projects(&info);
    let projects = listed["projects"].as_array().expect("projects array");
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0]["id"], json!(personal_id));
    assert_eq!(projects[1]["id"], json!(acme_id));

    // Show by id matches the create result.
    let shown = fetch_project(&info, &acme_id);
    assert_eq!(shown.status, 200);
    assert_project_value(
        &shown.json(),
        "ACME",
        "Acme",
        ProjectKind::Standard,
        AutonomyLevel::OpenPr,
        "shown project",
    );

    // The commit emitted its host project_created event referencing the row.
    let events = fetch_events(&info);
    assert_eq!(events.len(), 2);
    assert_project_created_event(&events[1], 2, &acme_id);
    assert_eq!(events[1]["payload"]["key"], json!("ACME"));
    assert_eq!(events[1]["payload"]["name"], json!("Acme"));
    assert_eq!(events[1]["payload"]["kind"], json!("standard"));
    assert_eq!(events[1]["payload"]["autonomy"], json!("open_pr"));

    // Replaying the same commandId and payload returns the stored result and
    // writes nothing.
    let replay = post_command(&info, &create_body);
    assert_eq!(replay.status, 200);
    assert_eq!(replay.json(), created_value, "replay must be identical");
    assert_eq!(fetch_events(&info).len(), 2);
    assert_eq!(
        fetch_projects(&info)["projects"].as_array().map(Vec::len),
        Some(2)
    );

    // A duplicate key under a fresh commandId is an atomic conflict.
    let duplicate_id = "0190d8f0-0000-7000-8000-000000000a02";
    let duplicate = post_command(
        &info,
        &create_project_command(duplicate_id, "ACME", "Other", None),
    );
    assert_error_envelope(
        &duplicate,
        409,
        "conflict",
        "project command conflicts with current state",
        None,
        &info.token,
    );
    assert_eq!(fetch_events(&info).len(), 2, "conflict writes no event");
    assert_eq!(
        fetch_projects(&info)["projects"].as_array().map(Vec::len),
        Some(2),
        "conflict writes no row"
    );

    // Update the display name, then the autonomy; each commits an event.
    let rename_id = "0190d8f0-0000-7000-8000-000000000a03";
    let renamed = post_command(
        &info,
        &update_project_command(rename_id, &acme_id, Some("Acme II"), None),
    );
    assert_eq!(renamed.status, 200, "body: {}", renamed.body_text());
    assert_eq!(renamed.json()["commandId"], json!(rename_id));
    assert_eq!(renamed.json()["result"]["type"], json!("project_updated"));
    assert_project_value(
        &renamed.json()["result"]["content"],
        "ACME",
        "Acme II",
        ProjectKind::Standard,
        AutonomyLevel::OpenPr,
        "renamed project",
    );

    let autonomy_id = "0190d8f0-0000-7000-8000-000000000a04";
    let updated = post_command(
        &info,
        &update_project_command(autonomy_id, &acme_id, None, Some("ask")),
    );
    assert_eq!(updated.status, 200);
    assert_eq!(updated.json()["result"]["type"], json!("project_updated"));
    assert_project_value(
        &updated.json()["result"]["content"],
        "ACME",
        "Acme II",
        ProjectKind::Standard,
        AutonomyLevel::Ask,
        "updated project",
    );

    let events = fetch_events(&info);
    assert_eq!(events.len(), 4);
    for (index, (expected_seq, expected_name, expected_autonomy)) in
        [(3u64, "Acme II", "open_pr"), (4, "Acme II", "ask")]
            .into_iter()
            .enumerate()
    {
        let index = index + 2;
        assert_eq!(events[index]["type"], json!("project_updated"));
        assert_eq!(events[index]["seq"], json!(expected_seq));
        assert_eq!(events[index]["actor"], json!({ "kind": "host" }));
        assert_eq!(events[index]["refs"]["projectId"], json!(acme_id));
        assert_keys(&events[index]["payload"], &["autonomy", "key", "name"]);
        assert_eq!(events[index]["payload"]["key"], json!("ACME"));
        assert_eq!(events[index]["payload"]["name"], json!(expected_name));
        assert_eq!(
            events[index]["payload"]["autonomy"],
            json!(expected_autonomy)
        );
    }

    // An update carrying no mutable field is refused and writes nothing.
    let empty_update_id = "0190d8f0-0000-7000-8000-000000000a05";
    let empty_body = update_project_command(empty_update_id, &acme_id, None, None);
    let refused = post_command(&info, &empty_body);
    assert_error_envelope(
        &refused,
        400,
        "invalid_command",
        "project update requires name or autonomy",
        None,
        &info.token,
    );
    // The refusal wrote no receipt: the same commandId stays usable and the
    // state and timeline are untouched.
    assert_eq!(fetch_events(&info).len(), 4);
    assert_eq!(
        fetch_projects(&info)["projects"].as_array().map(Vec::len),
        Some(2)
    );

    // Updating an unknown Project is not_found and writes nothing.
    let missing_update_id = "0190d8f0-0000-7000-8000-000000000a06";
    let missing_project_id = "0190d8f0-0000-7000-8000-000000000fff";
    let missing = post_command(
        &info,
        &update_project_command(missing_update_id, missing_project_id, Some("Nope"), None),
    );
    assert_error_envelope(&missing, 404, "not_found", "not found", None, &info.token);
    assert_eq!(fetch_events(&info).len(), 4);

    // Replay of the accepted updates returns the stored results.
    let rename_replay = post_command(
        &info,
        &update_project_command(rename_id, &acme_id, Some("Acme II"), None),
    );
    assert_eq!(rename_replay.status, 200);
    assert_eq!(rename_replay.json(), renamed.json());
    assert_eq!(fetch_events(&info).len(), 4);
}

#[test]
fn create_refusals_are_typed_atomic_and_leave_command_ids_usable() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (_guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    assert_personal_seed_project(&info);

    const KEY_GRAMMAR: &str =
        "project key must be 2-10 uppercase letters or digits starting with a letter";
    let cases: &[(&str, Value, &str, &str, Option<&str>)] = &[
        (
            "0190d8f0-0000-7000-8000-000000000b01",
            json!({"type": "create_project", "content": {"key": "", "name": "Acme"}}),
            "invalid_command",
            "project key must not be empty",
            Some("key"),
        ),
        (
            "0190d8f0-0000-7000-8000-000000000b02",
            json!({"type": "create_project", "content": {"key": "A", "name": "Short"}}),
            "invalid_command",
            KEY_GRAMMAR,
            Some("key"),
        ),
        (
            "0190d8f0-0000-7000-8000-000000000b03",
            json!({"type": "create_project", "content": {"key": "ABCDEFGHIJK", "name": "Long"}}),
            "invalid_command",
            KEY_GRAMMAR,
            Some("key"),
        ),
        (
            "0190d8f0-0000-7000-8000-000000000b04",
            json!({"type": "create_project", "content": {"key": "acme", "name": "Lower"}}),
            "invalid_command",
            KEY_GRAMMAR,
            Some("key"),
        ),
        (
            "0190d8f0-0000-7000-8000-000000000b05",
            json!({"type": "create_project", "content": {"key": "1ABC", "name": "Digit"}}),
            "invalid_command",
            KEY_GRAMMAR,
            Some("key"),
        ),
        (
            "0190d8f0-0000-7000-8000-000000000b06",
            json!({"type": "create_project", "content": {"key": "AB-CD", "name": "Hyphen"}}),
            "invalid_command",
            KEY_GRAMMAR,
            Some("key"),
        ),
        (
            "0190d8f0-0000-7000-8000-000000000b07",
            json!({"type": "create_project", "content": {"key": "PERSONAL", "name": "Reserved"}}),
            "invalid_command",
            "project key PERSONAL is reserved for the personal project",
            Some("key"),
        ),
        (
            "0190d8f0-0000-7000-8000-000000000b08",
            json!({"type": "create_project", "content": {"key": "ACME", "name": ""}}),
            "invalid_command",
            "project name must not be empty",
            Some("name"),
        ),
        (
            "0190d8f0-0000-7000-8000-000000000b0a",
            json!({"type": "create_project", "content": {"key": "ACME", "name": "Auto", "autonomy": "automatic"}}),
            "invalid_command",
            "autonomy must be one of ask, local_merge, open_pr",
            Some("autonomy"),
        ),
    ];

    for (command_id, command, code, message, field) in cases {
        let response = post_command(&info, &command_body(command_id, command));
        assert_error_envelope(&response, 400, code, message, *field, &info.token);
    }

    // Every refusal was atomic: only the seed row and seed event remain.
    assert_eq!(
        fetch_projects(&info)["projects"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(fetch_events(&info).len(), 1);

    // Validation failures wrote no receipt, so a refused commandId stays
    // usable with a valid payload; boundary grammar keys are accepted.
    let reused = post_command(
        &info,
        &create_project_command("0190d8f0-0000-7000-8000-000000000b01", "AB", "Two", None),
    );
    assert_eq!(reused.status, 200, "body: {}", reused.body_text());
    assert_eq!(reused.json()["result"]["type"], json!("project_created"));
    let ab_id = assert_project_value(
        &reused.json()["result"]["content"],
        "AB",
        "Two",
        ProjectKind::Standard,
        AutonomyLevel::OpenPr,
        "two-char project",
    );
    let ten = post_command(
        &info,
        &create_project_command(
            "0190d8f0-0000-7000-8000-000000000b0b",
            "ABCDEFGHIJ",
            "Ten",
            Some("local_merge"),
        ),
    );
    assert_eq!(ten.status, 200);
    assert_project_value(
        &ten.json()["result"]["content"],
        "ABCDEFGHIJ",
        "Ten",
        ProjectKind::Standard,
        AutonomyLevel::LocalMerge,
        "ten-char project",
    );
    assert_eq!(ab_id.len(), 36);
    assert_eq!(
        fetch_projects(&info)["projects"].as_array().map(Vec::len),
        Some(3)
    );
    assert_eq!(fetch_events(&info).len(), 3);
}

#[test]
fn prose_autonomy_aliases_are_refused_without_receipt_state_or_event() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (_guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    assert_personal_seed_project(&info);

    // Prose spellings are documentation vocabulary, not wire values: the
    // create path refuses them as typed invalid_command refusals naming the
    // refused setting in details.field.
    const ALIASES: [&str; 2] = ["local-merge", "open-pr"];
    for (index, alias) in ALIASES.iter().enumerate() {
        let command_id = format!("0190d8f0-0000-7000-8000-000000000e0{index}");
        let refused = post_command(
            &info,
            &create_project_command(&command_id, "FORGE", "Forge", Some(alias)),
        );
        assert_error_envelope(
            &refused,
            400,
            "invalid_command",
            "autonomy must be one of ask, local_merge, open_pr",
            Some("autonomy"),
            &info.token,
        );
    }

    // Both refusals wrote nothing: only the seed row and seed event remain.
    assert_eq!(
        fetch_projects(&info)["projects"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(fetch_events(&info).len(), 1);

    // No receipt was written either: a refused command id stays usable, and
    // replaying one with the canonical wire value commits normally.
    let accepted = post_command(
        &info,
        &create_project_command(
            "0190d8f0-0000-7000-8000-000000000e00",
            "FORGE",
            "Forge",
            Some("local_merge"),
        ),
    );
    assert_eq!(accepted.status, 200, "body: {}", accepted.body_text());
    assert_eq!(accepted.json()["result"]["type"], json!("project_created"));
    let forge_id = assert_project_value(
        &accepted.json()["result"]["content"],
        "FORGE",
        "Forge",
        ProjectKind::Standard,
        AutonomyLevel::LocalMerge,
        "wire autonomy project after alias refusal",
    );
    assert_eq!(fetch_events(&info).len(), 2);

    // The update path refuses the same prose spelling atomically.
    let update_id = "0190d8f0-0000-7000-8000-000000000e02";
    let update_refused = post_command(
        &info,
        &update_project_command(update_id, &forge_id, None, Some("open-pr")),
    );
    assert_error_envelope(
        &update_refused,
        400,
        "invalid_command",
        "autonomy must be one of ask, local_merge, open_pr",
        Some("autonomy"),
        &info.token,
    );
    assert_eq!(fetch_events(&info).len(), 2);
    assert_eq!(
        fetch_projects(&info)["projects"].as_array().map(Vec::len),
        Some(2)
    );
}

#[test]
fn personal_project_lock_refuses_with_structured_details_and_writes_nothing() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (_guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let personal_id = assert_personal_seed_project(&info);

    // Autonomy changes are locked on the personal Project.
    let autonomy_id = "0190d8f0-0000-7000-8000-000000000c01";
    let refused = post_command(
        &info,
        &update_project_command(autonomy_id, &personal_id, None, Some("open_pr")),
    );
    assert_error_envelope(
        &refused,
        409,
        "personal_project_locked",
        "personal project is locked",
        Some("autonomy"),
        &info.token,
    );

    // Curved binding set and clear are locked too.
    let bind_id = "0190d8f0-0000-7000-8000-000000000c02";
    let bind_refused = post_command(
        &info,
        &set_curved_binding_command(bind_id, &personal_id, "https://tracker.example.com", "TES"),
    );
    assert_error_envelope(
        &bind_refused,
        409,
        "personal_project_locked",
        "personal project is locked",
        Some("curvedBinding"),
        &info.token,
    );
    let clear_id = "0190d8f0-0000-7000-8000-000000000c03";
    let clear_refused = post_command(&info, &clear_curved_binding_command(clear_id, &personal_id));
    assert_error_envelope(
        &clear_refused,
        409,
        "personal_project_locked",
        "personal project is locked",
        Some("curvedBinding"),
        &info.token,
    );

    // Refusals wrote no receipt, no row change, and no event: replaying the
    // refused payloads refuses again instead of returning a stored result.
    let replay = post_command(
        &info,
        &update_project_command(autonomy_id, &personal_id, None, Some("open_pr")),
    );
    assert_error_envelope(
        &replay,
        409,
        "personal_project_locked",
        "personal project is locked",
        Some("autonomy"),
        &info.token,
    );
    let shown = fetch_project(&info, &personal_id);
    assert_eq!(shown.status, 200);
    assert_project_value(
        &shown.json(),
        "PERSONAL",
        "Personal",
        ProjectKind::Personal,
        AutonomyLevel::LocalMerge,
        "personal project after refusals",
    );
    assert_eq!(fetch_events(&info).len(), 1);

    // The display name stays editable under the same non-empty rule.
    let rename_id = "0190d8f0-0000-7000-8000-000000000c04";
    let renamed = post_command(
        &info,
        &update_project_command(rename_id, &personal_id, Some("My Personal"), None),
    );
    assert_eq!(renamed.status, 200, "body: {}", renamed.body_text());
    assert_eq!(renamed.json()["result"]["type"], json!("project_updated"));
    assert_project_value(
        &renamed.json()["result"]["content"],
        "PERSONAL",
        "My Personal",
        ProjectKind::Personal,
        AutonomyLevel::LocalMerge,
        "renamed personal project",
    );
    let events = fetch_events(&info);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1]["type"], json!("project_updated"));
    assert_eq!(events[1]["refs"]["projectId"], json!(personal_id));
    assert_eq!(events[1]["payload"]["name"], json!("My Personal"));
}

#[test]
fn curved_binding_set_clear_normalizes_and_refuses_typed() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (_guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let personal_id = assert_personal_seed_project(&info);
    let create_id = "0190d8f0-0000-7000-8000-000000000d01";
    let created = post_command(
        &info,
        &create_project_command(create_id, "FORGE", "Forge", Some("open_pr")),
    );
    assert_eq!(created.status, 200, "body: {}", created.body_text());
    // The canonical wire spelling is stored verbatim; prose spellings such
    // as `local-merge` are refused, asserted by the alias-refusal test.
    assert_project_value(
        &created.json()["result"]["content"],
        "FORGE",
        "Forge",
        ProjectKind::Standard,
        AutonomyLevel::OpenPr,
        "wire autonomy project",
    );
    let forge_id = created.json()["result"]["content"]["id"]
        .as_str()
        .expect("project id")
        .to_string();

    // Setting normalizes the raw URL to its HTTPS origin form.
    let set_id = "0190d8f0-0000-7000-8000-000000000d02";
    let set_body =
        set_curved_binding_command(set_id, &forge_id, "HTTPS://Tracker.Example.COM:443/", "TES");
    let set = post_command(&info, &set_body);
    assert_eq!(set.status, 200, "body: {}", set.body_text());
    assert_eq!(
        set.json()["result"]["type"],
        json!("project_curved_binding_changed")
    );
    let bound = set.json()["result"]["content"].clone();
    assert_keys(&bound, &PROJECT_KEYS);
    assert_eq!(bound["key"], json!("FORGE"));
    assert_eq!(bound["curvedBaseUrl"], json!("https://tracker.example.com"));
    assert_eq!(bound["curvedProjectKey"], json!("TES"));
    assert_eq!(bound["defaultRepoId"], Value::Null);

    // The show endpoint reflects the normalized binding.
    let shown = fetch_project(&info, &forge_id);
    assert_eq!(shown.status, 200);
    assert_eq!(
        shown.json()["curvedBaseUrl"],
        json!("https://tracker.example.com")
    );
    assert_eq!(shown.json()["curvedProjectKey"], json!("TES"));

    // The binding change committed a durable event referencing the row.
    let mut events = fetch_events(&info);
    assert_eq!(events.len(), 3);
    let binding_event = &events[2];
    assert_eq!(
        binding_event["type"],
        json!("project_curved_binding_changed")
    );
    assert_eq!(binding_event["seq"], json!(3));
    assert_eq!(binding_event["actor"], json!({ "kind": "host" }));
    assert_eq!(binding_event["refs"]["projectId"], json!(forge_id));
    assert_keys(
        binding_event,
        &["actor", "createdAt", "payload", "refs", "seq", "type"],
    );
    assert_keys(
        &binding_event["payload"],
        &["curvedBaseUrl", "curvedProjectKey", "key"],
    );
    assert_eq!(binding_event["payload"]["key"], json!("FORGE"));
    assert_eq!(
        binding_event["payload"]["curvedBaseUrl"],
        json!("https://tracker.example.com")
    );
    assert_eq!(binding_event["payload"]["curvedProjectKey"], json!("TES"));

    // Replaying the set returns the stored result and emits nothing new.
    let replay = post_command(&info, &set_body);
    assert_eq!(replay.status, 200);
    assert_eq!(replay.json(), set.json());
    events = fetch_events(&info);
    assert_eq!(events.len(), 3);

    // Rebinding replaces the existing binding.
    let rebind_id = "0190d8f0-0000-7000-8000-000000000d03";
    let rebound = post_command(
        &info,
        &set_curved_binding_command(
            rebind_id,
            &forge_id,
            "https://other.example.com:8443",
            "OPS",
        ),
    );
    assert_eq!(rebound.status, 200);
    assert_eq!(
        rebound.json()["result"]["content"]["curvedBaseUrl"],
        json!("https://other.example.com:8443")
    );
    assert_eq!(
        rebound.json()["result"]["content"]["curvedProjectKey"],
        json!("OPS")
    );
    assert_eq!(fetch_events(&info).len(), 4);

    // Clearing removes the binding and emits a cleared event.
    let clear_id = "0190d8f0-0000-7000-8000-000000000d04";
    let cleared = post_command(&info, &clear_curved_binding_command(clear_id, &forge_id));
    assert_eq!(cleared.status, 200);
    assert_eq!(
        cleared.json()["result"]["type"],
        json!("project_curved_binding_changed")
    );
    assert_eq!(
        cleared.json()["result"]["content"]["curvedBaseUrl"],
        Value::Null
    );
    assert_eq!(
        cleared.json()["result"]["content"]["curvedProjectKey"],
        Value::Null
    );
    let events = fetch_events(&info);
    assert_eq!(events.len(), 5);
    assert_eq!(events[4]["type"], json!("project_curved_binding_changed"));
    assert_eq!(events[4]["payload"]["curvedBaseUrl"], Value::Null);
    assert_eq!(events[4]["payload"]["curvedProjectKey"], Value::Null);

    // Clearing an unbound Project is an idempotent success storing only the
    // receipt: no event and no row change.
    let clear_again_id = "0190d8f0-0000-7000-8000-000000000d05";
    let clear_again = post_command(
        &info,
        &clear_curved_binding_command(clear_again_id, &forge_id),
    );
    assert_eq!(clear_again.status, 200);
    assert_eq!(
        clear_again.json()["result"]["type"],
        json!("project_curved_binding_changed")
    );
    assert_eq!(
        clear_again.json()["result"]["content"]["curvedBaseUrl"],
        Value::Null
    );
    let replay_clear = post_command(
        &info,
        &clear_curved_binding_command(clear_again_id, &forge_id),
    );
    assert_eq!(replay_clear.status, 200);
    assert_eq!(replay_clear.json(), clear_again.json());
    assert_eq!(
        fetch_events(&info).len(),
        5,
        "idempotent clear emits no event"
    );

    // Typed refusals: bad URLs and bad Curved keys leave state untouched.
    let url_cases: &[(&str, &str, &str)] = &[
        (
            "0190d8f0-0000-7000-8000-000000000d06",
            "http://tracker.example.com",
            "curvedBaseUrl",
        ),
        (
            "0190d8f0-0000-7000-8000-000000000d07",
            "https://user:pass@tracker.example.com",
            "curvedBaseUrl",
        ),
        (
            "0190d8f0-0000-7000-8000-000000000d08",
            "https://tracker.example.com/deep/path",
            "curvedBaseUrl",
        ),
    ];
    for (command_id, url, field) in url_cases {
        let response = post_command(
            &info,
            &set_curved_binding_command(command_id, &forge_id, url, "TES"),
        );
        assert_error_envelope(
            &response,
            400,
            "invalid_command",
            "curved base URL must be an https origin such as https://tracker.example.com",
            Some(field),
            &info.token,
        );
    }
    let bad_key = post_command(
        &info,
        &set_curved_binding_command(
            "0190d8f0-0000-7000-8000-000000000d09",
            &forge_id,
            "https://tracker.example.com",
            "tes",
        ),
    );
    assert_error_envelope(
        &bad_key,
        400,
        "invalid_command",
        "curved project key must be 2-10 uppercase letters or digits starting with a letter",
        Some("curvedProjectKey"),
        &info.token,
    );
    assert_eq!(fetch_events(&info).len(), 5, "refusals emit no events");
    let shown = fetch_project(&info, &forge_id);
    assert_eq!(shown.json()["curvedBaseUrl"], Value::Null);

    // Binding an unknown Project is not_found.
    let missing = post_command(
        &info,
        &set_curved_binding_command(
            "0190d8f0-0000-7000-8000-000000000d0a",
            "0190d8f0-0000-7000-8000-000000000fff",
            "https://tracker.example.com",
            "TES",
        ),
    );
    assert_error_envelope(&missing, 404, "not_found", "not found", None, &info.token);

    // The seeded personal Project keeps its own identity throughout.
    let shown_personal = fetch_project(&info, &personal_id);
    assert_eq!(shown_personal.json()["kind"], json!("personal"));
    assert_eq!(shown_personal.json()["autonomy"], json!("local_merge"));
}
