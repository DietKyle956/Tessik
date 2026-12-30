//! Real-binary integration test for the Repository surface (TES-92).
//!
//! Spawns the compiled `tessik-hub` binary against an isolated temporary
//! `TESSIK_HOME`, uses real temporary local git repositories as local
//! sources, and talks to the Hub over raw loopback TCP using exact wire JSON.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use tessik_contract::{
    CommandResponse, CommandResult, RepositoriesResponse, Repository, RepositoryDetail,
    RepositoryKind, Snapshot,
};

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const PERSONAL_LOCKED_MESSAGE: &str = "personal project is locked";
const REPOSITORY_KEYS: [&str; 10] = [
    "checks",
    "githubRequiredChecks",
    "id",
    "integrationBranch",
    "kind",
    "localPath",
    "name",
    "projectId",
    "releaseBranch",
    "riskyPaths",
];
const REPOSITORY_SUMMARY_KEYS: [&str; 9] = [
    "checks",
    "githubRequiredChecks",
    "id",
    "integrationBranch",
    "kind",
    "name",
    "projectId",
    "releaseBranch",
    "riskyPaths",
];

type Header = (String, String);
type HeaderList = Vec<Header>;

/// Serializes real-binary tests within this test binary.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

struct Sandbox {
    dir: TempDir,
    home: PathBuf,
    fake_home: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("create tempdir");
        let home = dir.path().join("home");
        let fake_home = dir.path().join("fake-home");
        Self {
            dir,
            home,
            fake_home,
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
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
    let mut expected_sorted = expected.to_vec();
    expected_sorted.sort_unstable();
    assert_eq!(
        keys,
        expected_sorted,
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

fn assert_error_response(
    response: &HttpResponse,
    expected_status: u16,
    expected_code: &str,
    expected_message: &str,
    expected_details: Option<Value>,
    token: &str,
    forbidden_echoes: &[&str],
) {
    assert_eq!(
        response.status,
        expected_status,
        "expected status {expected_status}, body: {}",
        response.body_text()
    );
    response.assert_no_secret(token);
    let body = response.body_text();
    for forbidden in forbidden_echoes {
        assert!(
            !body.contains(forbidden),
            "error response echoed input {forbidden:?}: {body}"
        );
    }
    let value = response.json();
    assert_keys(&value, &["error"]);
    let error = &value["error"];
    let mut expected_keys = vec!["code", "message", "requestId", "retryable"];
    if expected_details.is_some() {
        expected_keys.push("details");
    }
    assert_keys(error, &expected_keys);
    assert_eq!(error["code"], json!(expected_code));
    assert_eq!(error["message"], json!(expected_message));
    assert_eq!(error["retryable"], json!(false));
    assert!(
        error["requestId"].as_str().is_some_and(|id| !id.is_empty()),
        "error must carry a correlation requestId"
    );
    match expected_details {
        Some(details) => assert_eq!(error["details"], details),
        None => assert!(
            error.get("details").is_none(),
            "unused refusals must omit details entirely: {body}"
        ),
    }
}

fn assert_missing_branch_error(
    response: &HttpResponse,
    token: &str,
    expected_branch: &str,
    forbidden: &[&str],
) -> String {
    assert_eq!(
        response.status,
        409,
        "expected 409 missing_branch, body: {}",
        response.body_text()
    );
    response.assert_no_secret(token);
    let body = response.body_text();
    for forbidden in forbidden {
        assert!(
            !body.contains(forbidden),
            "error response echoed input {forbidden:?}: {body}"
        );
    }
    let value = response.json();
    assert_keys(&value, &["error"]);
    let error = &value["error"];
    assert_keys(
        error,
        &["code", "details", "message", "requestId", "retryable"],
    );
    assert_eq!(error["code"], json!("missing_branch"));
    assert_eq!(error["message"], json!("branch does not exist"));
    assert_eq!(error["retryable"], json!(false));
    assert!(error["requestId"].as_str().is_some_and(|id| !id.is_empty()));
    assert_keys(&error["details"], &["branch", "repoId"]);
    assert_eq!(error["details"]["branch"], json!(expected_branch));
    let repo_id = error["details"]["repoId"]
        .as_str()
        .expect("missing branch repoId")
        .to_string();
    assert_uuid_shape(&repo_id, "missing branch repoId");
    repo_id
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

fn get_response(info: &HubInfo, path: &str) -> HttpResponse {
    let response = http_request(info.port, "GET", path, &base_headers(info), &[]);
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

fn create_project_command(command_id: &str, key: &str, name: &str) -> String {
    command_body(
        command_id,
        &json!({
            "type": "create_project",
            "content": { "key": key, "name": name }
        }),
    )
}

fn create_standard_project(info: &HubInfo, key: &str, name: &str) -> String {
    let response = post_command(
        info,
        &create_project_command(&format!("cmd-create-{key}"), key, name),
    );
    assert_eq!(
        response.status,
        200,
        "create project {key} failed: {}",
        response.body_text()
    );
    let value = response.json();
    value["result"]["content"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("project id missing: {}", response.body_text()))
        .to_string()
}

fn fetch_personal_project_id(info: &HubInfo) -> String {
    let response = get_response(info, "/api/projects");
    assert_eq!(response.status, 200);
    let value = response.json();
    value["projects"]
        .as_array()
        .expect("projects array")
        .iter()
        .find(|project| project["key"] == json!("PERSONAL"))
        .and_then(|project| project["id"].as_str())
        .unwrap_or_else(|| panic!("personal project missing: {}", response.body_text()))
        .to_string()
}

fn create_repository_command(command_id: &str, content: Value) -> String {
    command_body(
        command_id,
        &json!({ "type": "create_repository", "content": content }),
    )
}

fn update_repository_command(command_id: &str, content: Value) -> String {
    command_body(
        command_id,
        &json!({ "type": "update_repository", "content": content }),
    )
}

fn remove_repository_command(command_id: &str, repo_id: &str) -> String {
    command_body(
        command_id,
        &json!({
            "type": "remove_repository",
            "content": { "repoId": repo_id }
        }),
    )
}

fn set_default_repo_command(command_id: &str, project_id: &str, repo_id: Option<&str>) -> String {
    let mut content = json!({ "projectId": project_id });
    if let Some(repo_id) = repo_id {
        content["repoId"] = json!(repo_id);
    }
    command_body(
        command_id,
        &json!({ "type": "set_project_default_repo", "content": content }),
    )
}

fn fetch_events(info: &HubInfo, query: &str) -> Vec<Value> {
    let path = if query.is_empty() {
        "/api/events?afterSeq=0".to_string()
    } else {
        format!("/api/events?afterSeq=0&{query}")
    };
    let response = get_response(info, &path);
    assert_eq!(
        response.status,
        200,
        "GET {path} failed: {}",
        response.body_text()
    );
    let value = response.json();
    value["events"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| panic!("events must be an array: {}", response.body_text()))
}

fn fetch_repositories_value(info: &HubInfo) -> Value {
    let response = get_response(info, "/api/repositories");
    assert_eq!(
        response.status,
        200,
        "GET /api/repositories failed: {}",
        response.body_text()
    );
    response.json()
}

fn fetch_repository_response(info: &HubInfo, repo_id: &str) -> HttpResponse {
    get_response(info, &format!("/api/repositories/{repo_id}"))
}

fn fetch_snapshot_value(info: &HubInfo) -> Value {
    let response = get_response(info, "/api/snapshot");
    assert_eq!(
        response.status,
        200,
        "GET /api/snapshot failed: {}",
        response.body_text()
    );
    response.json()
}

fn run_git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Tessik Test")
        .env("GIT_AUTHOR_EMAIL", "tessik-test@example.com")
        .env("GIT_COMMITTER_NAME", "Tessik Test")
        .env("GIT_COMMITTER_EMAIL", "tessik-test@example.com")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn init_repo(path: &Path, branch: &str) {
    fs::create_dir_all(path).expect("create repo dir");
    run_git(path, &["init", "-b", branch]);
    run_git(path, &["commit", "--allow-empty", "-m", "init"]);
}

fn create_local_repo(info: &HubInfo, project_id: &str, name: &str, path: &Path) -> (String, Value) {
    let response = post_command(
        info,
        &create_repository_command(
            &format!("cmd-create-repo-{name}"),
            json!({
                "projectId": project_id,
                "name": name,
                "kind": "local",
                "localPath": path.to_str().expect("utf8 repo path"),
            }),
        ),
    );
    assert_eq!(
        response.status,
        200,
        "create repository {name} failed: {}",
        response.body_text()
    );
    let value = response.json();
    let repo_id = value["result"]["content"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("repository id missing: {}", response.body_text()))
        .to_string();
    (repo_id, value)
}

fn assert_repository_event_refs(event: &Value, project_id: &str, repo_id: &str) {
    assert_keys(
        &event["refs"],
        &[
            "cardId",
            "droneId",
            "projectId",
            "repoId",
            "sessionId",
            "taskId",
        ],
    );
    assert_eq!(event["refs"]["projectId"], json!(project_id));
    assert_eq!(event["refs"]["repoId"], json!(repo_id));
    assert_eq!(event["refs"]["taskId"], Value::Null);
    assert_eq!(event["refs"]["droneId"], Value::Null);
    assert_eq!(event["refs"]["cardId"], Value::Null);
    assert_eq!(event["refs"]["sessionId"], Value::Null);
    assert_keys(
        event,
        &["actor", "createdAt", "payload", "refs", "seq", "type"],
    );
    assert_valid_rfc3339_utc(
        event["createdAt"].as_str().expect("createdAt string"),
        "event createdAt",
    );
}

fn assert_project_only_event_refs(event: &Value, project_id: &str) {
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

#[test]
fn repositories_read_endpoints_snapshot_and_events_shape() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let project_id = create_standard_project(&info, "ACME", "Acme");
    let repo_path = sandbox.root().join("acme-app");
    init_repo(&repo_path, "working");
    run_git(&repo_path, &["branch", "release"]);
    let repo_path_text = repo_path.to_str().expect("utf8 repo path").to_string();

    let empty = fetch_repositories_value(&info);
    assert_keys(&empty, &["repositories"]);
    assert_eq!(empty["repositories"], json!([]));

    let command_id = "0190d8f0-0000-7000-8000-000000000100";
    let response = post_command(
        &info,
        &create_repository_command(
            command_id,
            json!({
                "projectId": project_id,
                "name": "acme-app",
                "kind": "local",
                "localPath": repo_path_text,
                "integrationBranch": "working",
                "releaseBranch": "release",
                "checks": [{"name": "unit", "command": "cargo test -p acme-core"}],
                "githubRequiredChecks": ["CI / build"],
                "riskyPaths": [".github/workflows/**", "**/migrations/**"],
            }),
        ),
    );
    assert_eq!(response.status, 200, "body: {}", response.body_text());
    let response_value = response.json();
    assert_keys(&response_value, &["commandId", "result"]);
    assert_eq!(response_value["commandId"], json!(command_id));
    assert_keys(&response_value["result"], &["content", "type"]);
    assert_eq!(
        response_value["result"]["type"],
        json!("repository_created")
    );
    let repo_content = response_value["result"]["content"].clone();
    assert_keys(&repo_content, &REPOSITORY_KEYS);
    let repo_id = repo_content["id"].as_str().expect("repo id").to_string();
    assert_uuid_shape(&repo_id, "repository id");
    assert_eq!(repo_content["projectId"], json!(project_id));
    assert_eq!(repo_content["name"], json!("acme-app"));
    assert_eq!(repo_content["kind"], json!("local"));
    assert_eq!(repo_content["localPath"], json!(repo_path_text));
    assert_eq!(repo_content["integrationBranch"], json!("working"));
    assert_eq!(repo_content["releaseBranch"], json!("release"));
    assert_eq!(
        repo_content["checks"],
        json!([{"name": "unit", "command": "cargo test -p acme-core"}])
    );
    assert_eq!(repo_content["githubRequiredChecks"], json!(["CI / build"]));
    assert_eq!(
        repo_content["riskyPaths"],
        json!([".github/workflows/**", "**/migrations/**"])
    );

    let decoded: CommandResponse =
        serde_json::from_slice(&response.body).expect("CommandResponse decode");
    let CommandResult::RepositoryCreated(created) = decoded.result else {
        panic!("expected repository_created result: {decoded:?}");
    };
    let _: &Repository = &created;
    assert_eq!(created.id, repo_id);
    assert_eq!(created.kind, RepositoryKind::Local);
    assert_eq!(created.local_path.as_deref(), Some(repo_path_text.as_str()));
    assert_eq!(created.release_branch.as_deref(), Some("release"));

    // List returns the same Repository wire shape.
    let listed_value = fetch_repositories_value(&info);
    assert_keys(&listed_value, &["repositories"]);
    let listed = listed_value["repositories"]
        .as_array()
        .expect("repositories array");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0], repo_content);
    let decoded_list: RepositoriesResponse =
        serde_json::from_value(listed_value).expect("RepositoriesResponse decode");
    assert_eq!(decoded_list.repositories[0], created);

    // Detail returns flat RepositoryDetail including localPath for local kind.
    let detail_response = fetch_repository_response(&info, &repo_id);
    assert_eq!(detail_response.status, 200);
    let detail_value = detail_response.json();
    assert_keys(&detail_value, &REPOSITORY_KEYS);
    assert_eq!(detail_value, repo_content);
    let detail: RepositoryDetail =
        serde_json::from_slice(&detail_response.body).expect("RepositoryDetail decode");
    assert_eq!(detail.id, repo_id);
    assert_eq!(detail.local_path.as_deref(), Some(repo_path_text.as_str()));

    let missing_response = fetch_repository_response(&info, "0190d8f0-0000-7000-8000-000000000abc");
    assert_error_response(
        &missing_response,
        404,
        "not_found",
        "not found",
        None,
        &info.token,
        &[],
    );

    // Snapshot nests RepositorySummary without localPath.
    let snapshot_value = fetch_snapshot_value(&info);
    let snapshot: Snapshot =
        serde_json::from_value(snapshot_value.clone()).expect("Snapshot decode");
    let project = snapshot
        .projects
        .iter()
        .find(|project| project.id == project_id)
        .expect("project in snapshot");
    assert_eq!(project.repositories.len(), 1);
    let summary = &project.repositories[0];
    assert_eq!(summary.id, repo_id);
    assert_eq!(summary.name, "acme-app");
    assert_eq!(summary.kind, RepositoryKind::Local);
    assert_eq!(summary.integration_branch, "working");
    assert_eq!(summary.release_branch.as_deref(), Some("release"));
    let summary_value = snapshot_value["projects"]
        .as_array()
        .expect("snapshot projects array")
        .iter()
        .find(|value| value["id"] == json!(project_id))
        .expect("project raw")["repositories"][0]
        .clone();
    assert_keys(&summary_value, &REPOSITORY_SUMMARY_KEYS);
    assert!(summary_value.get("localPath").is_none());
    assert!(summary_value.get("githubSlug").is_none());
    assert!(summary_value.get("githubRemoteUrl").is_none());

    // Events carry projectId + repoId refs; the legacy seed omits repoId.
    let events = fetch_events(&info, "");
    let seed = events
        .iter()
        .find(|event| event["type"] == json!("project_created"))
        .expect("seed project_created event");
    assert_project_only_event_refs(seed, &fetch_personal_project_id(&info));
    let created_event = events
        .iter()
        .find(|event| event["type"] == json!("repository_created"))
        .expect("repository_created event");
    assert_repository_event_refs(created_event, &project_id, &repo_id);
    assert_eq!(created_event["actor"], json!({"kind": "host"}));
    assert_keys(
        &created_event["payload"],
        &["integrationBranch", "kind", "name", "releaseBranch"],
    );
    assert_eq!(created_event["payload"]["name"], json!("acme-app"));
    assert_eq!(created_event["payload"]["kind"], json!("local"));
    assert_eq!(
        created_event["payload"]["integrationBranch"],
        json!("working")
    );
    assert_eq!(created_event["payload"]["releaseBranch"], json!("release"));

    // repoId filter selects only events referencing that Repository.
    let filtered = fetch_events(&info, &format!("repoId={repo_id}"));
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0]["type"], json!("repository_created"));
    assert_eq!(filtered[0]["refs"]["repoId"], json!(repo_id));

    let unknown_filter = fetch_events(&info, "repoId=0190d8f0-0000-7000-8000-000000000abc");
    assert!(unknown_filter.is_empty());

    // Encoded repoId decodes to the same filter.
    let encoded = repo_id.replace('-', "%2D");
    let encoded_filtered = fetch_events(&info, &format!("repoId={encoded}"));
    assert_eq!(encoded_filtered.len(), 1);
    assert_eq!(encoded_filtered[0]["refs"]["repoId"], json!(repo_id));

    drop(guard);
}

#[test]
fn repository_create_refusals_are_typed_atomic_and_keep_command_ids_usable() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let personal_id = fetch_personal_project_id(&info);
    let project_id = create_standard_project(&info, "ACME", "Acme");

    let repo_path = sandbox.root().join("acme-app");
    init_repo(&repo_path, "working");
    let repo_path_text = repo_path.to_str().expect("utf8 repo path").to_string();
    let non_git_dir = sandbox.root().join("not-a-git-repo-sentinel");
    fs::create_dir_all(&non_git_dir).expect("create non-git dir");
    let non_git_text = non_git_dir.to_str().expect("utf8 non-git path").to_string();
    let missing_path = sandbox.root().join("missing-repo-sentinel");
    let missing_path_text = missing_path
        .to_str()
        .expect("utf8 missing path")
        .to_string();

    let baseline_events = fetch_events(&info, "").len();
    let sequence = std::cell::Cell::new(900u32);
    let next_command_id = || {
        let next = sequence.get() + 1;
        sequence.set(next);
        format!("0190d8f0-0000-7000-8000-{next:012}")
    };

    let expect_refused = |content: Value,
                          status: u16,
                          code: &str,
                          message: &str,
                          details: Option<Value>,
                          forbidden: &[&str]| {
        let command_id = next_command_id();
        let response = post_command(&info, &create_repository_command(&command_id, content));
        assert_error_response(
            &response,
            status,
            code,
            message,
            details,
            &info.token,
            forbidden,
        );
        assert_eq!(
            fetch_repositories_value(&info)["repositories"],
            json!([]),
            "refused command must not write a Repository"
        );
        assert_eq!(
            fetch_events(&info, "").len(),
            baseline_events,
            "refused command must not write an event"
        );
    };

    // Relative path.
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "bad-path",
            "kind": "local",
            "localPath": "relative/path-sentinel"
        }),
        400,
        "invalid_command",
        "local path must be absolute",
        Some(json!({"field": "localPath"})),
        &["relative/path-sentinel"],
    );

    // Nonexistent and non-git paths have distinct static refusals and never
    // echo the path.
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "missing-path",
            "kind": "local",
            "localPath": missing_path_text
        }),
        400,
        "invalid_command",
        "local path does not exist",
        Some(json!({"field": "localPath"})),
        &[missing_path_text.as_str()],
    );
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "non-git-path",
            "kind": "local",
            "localPath": non_git_text
        }),
        400,
        "invalid_command",
        "local path is not a git repository",
        Some(json!({"field": "localPath"})),
        &[non_git_text.as_str()],
    );

    // Missing integration branch (generated repoId in details).
    let response = post_command(
        &info,
        &create_repository_command(
            &next_command_id(),
            json!({
                "projectId": project_id,
                "name": "missing-integration",
                "kind": "local",
                "localPath": repo_path_text,
                "integrationBranch": "main"
            }),
        ),
    );
    let generated_id =
        assert_missing_branch_error(&response, &info.token, "main", &[repo_path_text.as_str()]);
    let _ = generated_id;
    assert_eq!(fetch_repositories_value(&info)["repositories"], json!([]));
    assert_eq!(fetch_events(&info, "").len(), baseline_events);

    // Missing release branch.
    let response = post_command(
        &info,
        &create_repository_command(
            &next_command_id(),
            json!({
                "projectId": project_id,
                "name": "missing-release",
                "kind": "local",
                "localPath": repo_path_text,
                "releaseBranch": "release"
            }),
        ),
    );
    let _ = assert_missing_branch_error(
        &response,
        &info.token,
        "release",
        &[repo_path_text.as_str()],
    );
    assert_eq!(fetch_repositories_value(&info)["repositories"], json!([]));
    assert_eq!(fetch_events(&info, "").len(), baseline_events);

    // Branch grammar and same-branch refusals.
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "bad-integration",
            "kind": "local",
            "localPath": repo_path_text,
            "integrationBranch": "bad..branch"
        }),
        400,
        "invalid_command",
        "integration branch is not a valid branch name",
        Some(json!({"field": "integrationBranch"})),
        &[],
    );
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "bad-release",
            "kind": "local",
            "localPath": repo_path_text,
            "releaseBranch": "refs/heads/main"
        }),
        400,
        "invalid_command",
        "release branch is not a valid branch name",
        Some(json!({"field": "releaseBranch"})),
        &[],
    );
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "same-branch",
            "kind": "local",
            "localPath": repo_path_text,
            "integrationBranch": "working",
            "releaseBranch": "working"
        }),
        400,
        "invalid_command",
        "integration and release branches must differ",
        Some(json!({"field": "releaseBranch"})),
        &[],
    );

    // Policy list validation and bounds.
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "dup-checks",
            "kind": "local",
            "localPath": repo_path_text,
            "checks": [
                {"name": "unit", "command": "cargo test"},
                {"name": "unit", "command": "cargo test --all"}
            ]
        }),
        400,
        "invalid_command",
        "check names must be unique",
        Some(json!({"field": "checks"})),
        &[],
    );
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "dup-required",
            "kind": "local",
            "localPath": repo_path_text,
            "githubRequiredChecks": ["CI", "CI"]
        }),
        400,
        "invalid_command",
        "required check names must be unique",
        Some(json!({"field": "githubRequiredChecks"})),
        &[],
    );
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "bad-risky",
            "kind": "local",
            "localPath": repo_path_text,
            "riskyPaths": ["../escape"]
        }),
        400,
        "invalid_command",
        "risky path must be a relative glob",
        Some(json!({"field": "riskyPaths"})),
        &[],
    );
    let too_many_checks: Vec<Value> = (0..33)
        .map(|index| json!({"name": format!("check-{index}"), "command": "true"}))
        .collect();
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "too-many-checks",
            "kind": "local",
            "localPath": repo_path_text,
            "checks": too_many_checks
        }),
        400,
        "invalid_command",
        "too many checks",
        Some(json!({"field": "checks"})),
        &[],
    );
    let too_many_required: Vec<String> = (0..33).map(|index| format!("req-{index}")).collect();
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "too-many-required",
            "kind": "local",
            "localPath": repo_path_text,
            "githubRequiredChecks": too_many_required
        }),
        400,
        "invalid_command",
        "too many required checks",
        Some(json!({"field": "githubRequiredChecks"})),
        &[],
    );
    let too_many_risky: Vec<String> = (0..65).map(|index| format!("path-{index}/**")).collect();
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "too-many-risky",
            "kind": "local",
            "localPath": repo_path_text,
            "riskyPaths": too_many_risky
        }),
        400,
        "invalid_command",
        "too many risky paths",
        Some(json!({"field": "riskyPaths"})),
        &[],
    );

    // Kind/source shape refusals.
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "github-kind",
            "kind": "github"
        }),
        400,
        "invalid_command",
        "repository kind is not supported",
        Some(json!({"field": "kind"})),
        &[],
    );
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "local-slug",
            "kind": "local",
            "localPath": repo_path_text,
            "githubSlug": "acme/acme-app"
        }),
        400,
        "invalid_command",
        "local repository must not set a github slug",
        Some(json!({"field": "githubSlug"})),
        &[],
    );
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "local-remote",
            "kind": "local",
            "localPath": repo_path_text,
            "githubRemoteUrl": "https://github.com/acme/acme-app.git"
        }),
        400,
        "invalid_command",
        "local repository must not set a github remote URL",
        Some(json!({"field": "githubRemoteUrl"})),
        &[],
    );
    expect_refused(
        json!({
            "projectId": project_id,
            "name": "  ",
            "kind": "local",
            "localPath": repo_path_text
        }),
        400,
        "invalid_command",
        "repository name must not be empty",
        Some(json!({"field": "name"})),
        &[],
    );

    // Personal project lock runs before git work.
    expect_refused(
        json!({
            "projectId": personal_id,
            "name": "personal-repo",
            "kind": "local",
            "localPath": missing_path_text
        }),
        409,
        "personal_project_locked",
        PERSONAL_LOCKED_MESSAGE,
        Some(json!({"field": "repository"})),
        &[missing_path_text.as_str()],
    );

    // Unknown project.
    expect_refused(
        json!({
            "projectId": "0190d8f0-0000-7000-8000-000000000abc",
            "name": "unknown-project",
            "kind": "local",
            "localPath": repo_path_text
        }),
        404,
        "not_found",
        "not found",
        None,
        &[],
    );

    // A refused command id remains usable with a valid minimal payload; the
    // omitted optional fields apply their defaults.
    let reusable_id = "0190d8f0-0000-7000-8000-000000000777";
    let refused = post_command(
        &info,
        &create_repository_command(
            reusable_id,
            json!({
                "projectId": project_id,
                "name": "reused",
                "kind": "local",
                "localPath": non_git_text
            }),
        ),
    );
    assert_error_response(
        &refused,
        400,
        "invalid_command",
        "local path is not a git repository",
        Some(json!({"field": "localPath"})),
        &info.token,
        &[non_git_text.as_str()],
    );
    let accepted = post_command(
        &info,
        &create_repository_command(
            reusable_id,
            json!({
                "projectId": project_id,
                "name": "minimal",
                "kind": "local",
                "localPath": repo_path_text
            }),
        ),
    );
    assert_eq!(accepted.status, 200, "body: {}", accepted.body_text());
    let accepted_value = accepted.json();
    let content = &accepted_value["result"]["content"];
    assert_eq!(
        accepted_value["result"]["type"],
        json!("repository_created")
    );
    assert_eq!(content["name"], json!("minimal"));
    assert_eq!(content["integrationBranch"], json!("working"));
    assert_eq!(content["releaseBranch"], Value::Null);
    assert_eq!(content["checks"], json!([]));
    assert_eq!(content["githubRequiredChecks"], json!([]));
    assert_eq!(content["riskyPaths"], json!([]));
    assert_eq!(content["localPath"], json!(repo_path_text));
    let minimal_id = content["id"].as_str().expect("minimal repo id");
    let events = fetch_events(&info, "");
    assert_eq!(events.len(), baseline_events + 1);
    let created_event = events
        .iter()
        .find(|event| event["type"] == json!("repository_created"))
        .expect("repository_created event");
    assert_repository_event_refs(created_event, &project_id, minimal_id);
    assert_keys(
        &created_event["payload"],
        &["integrationBranch", "kind", "name"],
    );

    drop(guard);
}

#[test]
fn repository_update_replaces_fields_and_refuses_typed() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let project_id = create_standard_project(&info, "ACME", "Acme");
    let repo_path = sandbox.root().join("acme-app");
    init_repo(&repo_path, "working");
    run_git(&repo_path, &["branch", "release"]);
    let repo_path_text = repo_path.to_str().expect("utf8 repo path").to_string();

    let create_response = post_command(
        &info,
        &create_repository_command(
            "0190d8f0-0000-7000-8000-000000000200",
            json!({
                "projectId": project_id,
                "name": "acme-app",
                "kind": "local",
                "localPath": repo_path_text,
                "integrationBranch": "working",
                "releaseBranch": "release",
                "checks": [{"name": "unit", "command": "cargo test"}],
                "githubRequiredChecks": ["CI"],
                "riskyPaths": ["src/**"]
            }),
        ),
    );
    assert_eq!(
        create_response.status,
        200,
        "body: {}",
        create_response.body_text()
    );
    let created_value = create_response.json();
    let repo_id = created_value["result"]["content"]["id"]
        .as_str()
        .expect("created repo id")
        .to_string();

    // Duplicate Repository names within the same Project conflict atomically.
    let events_before_duplicate = fetch_events(&info, "").len();
    let duplicate_name = post_command(
        &info,
        &create_repository_command(
            "0190d8f0-0000-7000-8000-000000000207",
            json!({
                "projectId": project_id,
                "name": "acme-app",
                "kind": "local",
                "localPath": repo_path_text
            }),
        ),
    );
    assert_error_response(
        &duplicate_name,
        409,
        "conflict",
        "repository command conflicts with current state",
        None,
        &info.token,
        &[],
    );
    assert_eq!(fetch_events(&info, "").len(), events_before_duplicate);
    let listed_after_duplicate = fetch_repositories_value(&info);
    assert_eq!(
        listed_after_duplicate["repositories"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    let update_id = "0190d8f0-0000-7000-8000-000000000201";
    let update_content = json!({
        "repoId": repo_id,
        "name": "acme-app-renamed",
        "integrationBranch": "release",
        "releaseBranch": null,
        "checks": [{"name": "lint", "command": "cargo clippy"}],
        "githubRequiredChecks": ["Lint"],
        "riskyPaths": ["crates/**", "*.lock"]
    });
    let update_response = post_command(
        &info,
        &update_repository_command(update_id, update_content.clone()),
    );
    assert_eq!(
        update_response.status,
        200,
        "body: {}",
        update_response.body_text()
    );
    let update_value = update_response.json();
    assert_eq!(update_value["result"]["type"], json!("repository_updated"));
    let updated = &update_value["result"]["content"];
    assert_keys(updated, &REPOSITORY_KEYS);
    assert_eq!(updated["id"], json!(repo_id));
    assert_eq!(updated["projectId"], json!(project_id));
    assert_eq!(updated["kind"], json!("local"));
    assert_eq!(updated["localPath"], json!(repo_path_text));
    assert_eq!(updated["name"], json!("acme-app-renamed"));
    assert_eq!(updated["integrationBranch"], json!("release"));
    assert_eq!(updated["releaseBranch"], Value::Null);
    assert_eq!(
        updated["checks"],
        json!([{"name": "lint", "command": "cargo clippy"}])
    );
    assert_eq!(updated["githubRequiredChecks"], json!(["Lint"]));
    assert_eq!(updated["riskyPaths"], json!(["crates/**", "*.lock"]));

    let detail_response = fetch_repository_response(&info, &repo_id);
    assert_eq!(detail_response.status, 200);
    assert_eq!(&detail_response.json(), updated);

    let events = fetch_events(&info, "");
    let updated_event = events
        .iter()
        .find(|event| event["type"] == json!("repository_updated"))
        .expect("repository_updated event");
    assert_repository_event_refs(updated_event, &project_id, &repo_id);
    assert_keys(&updated_event["payload"], &["integrationBranch", "name"]);
    assert_eq!(updated_event["payload"]["name"], json!("acme-app-renamed"));
    assert_eq!(
        updated_event["payload"]["integrationBranch"],
        json!("release")
    );

    let snapshot_value = fetch_snapshot_value(&info);
    let snapshot: Snapshot = serde_json::from_value(snapshot_value).expect("Snapshot decode");
    let project = snapshot
        .projects
        .iter()
        .find(|project| project.id == project_id)
        .expect("project");
    assert_eq!(project.repositories.len(), 1);
    assert_eq!(project.repositories[0].name, "acme-app-renamed");
    assert_eq!(project.repositories[0].integration_branch, "release");
    assert_eq!(project.repositories[0].release_branch, None);
    assert_eq!(project.repositories[0].checks.len(), 1);
    assert_eq!(project.repositories[0].checks[0].name, "lint");

    // Replay returns the stored result without another event.
    let event_count = fetch_events(&info, "").len();
    let replay = post_command(
        &info,
        &update_repository_command(update_id, update_content.clone()),
    );
    assert_eq!(replay.status, 200);
    assert_eq!(replay.json(), update_value);
    assert_eq!(fetch_events(&info, "").len(), event_count);

    // Reusing the command id with a different payload conflicts.
    let mut altered = update_content.clone();
    altered["name"] = json!("different-name");
    let conflict = post_command(&info, &update_repository_command(update_id, altered));
    assert_error_response(
        &conflict,
        409,
        "conflict",
        "repository command conflicts with current state",
        None,
        &info.token,
        &[],
    );
    assert_eq!(
        fetch_repository_response(&info, &repo_id).json(),
        updated.clone()
    );

    // Missing integration branch on update reports the stored repo id.
    let missing_integration = post_command(
        &info,
        &update_repository_command(
            "0190d8f0-0000-7000-8000-000000000202",
            json!({
                "repoId": repo_id,
                "name": "acme-app-renamed",
                "integrationBranch": "nonexistent",
                "releaseBranch": null,
                "checks": [],
                "githubRequiredChecks": [],
                "riskyPaths": []
            }),
        ),
    );
    assert_error_response(
        &missing_integration,
        409,
        "missing_branch",
        "branch does not exist",
        Some(json!({"repoId": repo_id, "branch": "nonexistent"})),
        &info.token,
        &[repo_path_text.as_str()],
    );

    // Missing release branch on update.
    let missing_release = post_command(
        &info,
        &update_repository_command(
            "0190d8f0-0000-7000-8000-000000000203",
            json!({
                "repoId": repo_id,
                "name": "acme-app-renamed",
                "integrationBranch": "release",
                "releaseBranch": "ghost",
                "checks": [],
                "githubRequiredChecks": [],
                "riskyPaths": []
            }),
        ),
    );
    assert_error_response(
        &missing_release,
        409,
        "missing_branch",
        "branch does not exist",
        Some(json!({"repoId": repo_id, "branch": "ghost"})),
        &info.token,
        &[repo_path_text.as_str()],
    );

    // Invalid grammar and duplicate checks on update are typed and atomic.
    let invalid_grammar = post_command(
        &info,
        &update_repository_command(
            "0190d8f0-0000-7000-8000-000000000204",
            json!({
                "repoId": repo_id,
                "name": "acme-app-renamed",
                "integrationBranch": "bad branch",
                "releaseBranch": null,
                "checks": [],
                "githubRequiredChecks": [],
                "riskyPaths": []
            }),
        ),
    );
    assert_error_response(
        &invalid_grammar,
        400,
        "invalid_command",
        "integration branch is not a valid branch name",
        Some(json!({"field": "integrationBranch"})),
        &info.token,
        &[],
    );
    let duplicate_checks = post_command(
        &info,
        &update_repository_command(
            "0190d8f0-0000-7000-8000-000000000205",
            json!({
                "repoId": repo_id,
                "name": "acme-app-renamed",
                "integrationBranch": "working",
                "releaseBranch": null,
                "checks": [
                    {"name": "dup", "command": "true"},
                    {"name": "dup", "command": "true"}
                ],
                "githubRequiredChecks": [],
                "riskyPaths": []
            }),
        ),
    );
    assert_error_response(
        &duplicate_checks,
        400,
        "invalid_command",
        "check names must be unique",
        Some(json!({"field": "checks"})),
        &info.token,
        &[],
    );
    assert_eq!(
        fetch_repository_response(&info, &repo_id).json(),
        updated.clone()
    );

    // Unknown Repository id is uniform not_found.
    let unknown = post_command(
        &info,
        &update_repository_command(
            "0190d8f0-0000-7000-8000-000000000206",
            json!({
                "repoId": "0190d8f0-0000-7000-8000-000000000abc",
                "name": "missing",
                "integrationBranch": "working",
                "releaseBranch": null,
                "checks": [],
                "githubRequiredChecks": [],
                "riskyPaths": []
            }),
        ),
    );
    assert_error_response(
        &unknown,
        404,
        "not_found",
        "not found",
        None,
        &info.token,
        &[],
    );

    drop(guard);
}

#[test]
fn default_repo_remove_cleanup_and_personal_lock() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = sandbox.home.clone();
    let (guard, info) = spawn_hub(sandbox.command(), &home);
    let personal_id = fetch_personal_project_id(&info);
    let project_a = create_standard_project(&info, "ACME", "Acme");
    let project_b = create_standard_project(&info, "BETA", "Beta Labs");

    let repo_a_path = sandbox.root().join("repo-a");
    init_repo(&repo_a_path, "working");
    let sentinel_path = repo_a_path.join("user-sentinel.txt");
    fs::write(&sentinel_path, b"keep-user-source").expect("write source sentinel");

    let repo_b_path = sandbox.root().join("repo-b");
    init_repo(&repo_b_path, "working");

    let (repo_a, _) = create_local_repo(&info, &project_a, "repo-a", &repo_a_path);
    let (repo_b, _) = create_local_repo(&info, &project_b, "repo-b", &repo_b_path);

    let outside_target = sandbox.root().join("outside-managed-target");
    fs::write(&outside_target, b"outside-keep").expect("write outside target");
    let managed_dir = home.join("repos").join(&repo_a);
    fs::create_dir_all(managed_dir.join("nested")).expect("create managed dir");
    fs::write(managed_dir.join("nested").join("clone.bin"), b"managed").expect("write managed");
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&outside_target, managed_dir.join("link-out")).expect("create managed symlink");
    }

    // Personal lock refuses default set and clear before membership checks.
    let personal_set = post_command(
        &info,
        &set_default_repo_command(
            "0190d8f0-0000-7000-8000-000000000300",
            &personal_id,
            Some(&repo_a),
        ),
    );
    assert_error_response(
        &personal_set,
        409,
        "personal_project_locked",
        PERSONAL_LOCKED_MESSAGE,
        Some(json!({"field": "defaultRepoId"})),
        &info.token,
        &[],
    );
    let personal_clear = post_command(
        &info,
        &set_default_repo_command("0190d8f0-0000-7000-8000-000000000301", &personal_id, None),
    );
    assert_error_response(
        &personal_clear,
        409,
        "personal_project_locked",
        PERSONAL_LOCKED_MESSAGE,
        Some(json!({"field": "defaultRepoId"})),
        &info.token,
        &[],
    );

    // Cross-project and unknown repositories are invalid_command defaultRepoId.
    let cross_project = post_command(
        &info,
        &set_default_repo_command(
            "0190d8f0-0000-7000-8000-000000000302",
            &project_a,
            Some(&repo_b),
        ),
    );
    assert_error_response(
        &cross_project,
        400,
        "invalid_command",
        "default repository must belong to the project",
        Some(json!({"field": "defaultRepoId"})),
        &info.token,
        &[],
    );
    let unknown_repo = post_command(
        &info,
        &set_default_repo_command(
            "0190d8f0-0000-7000-8000-000000000303",
            &project_a,
            Some("0190d8f0-0000-7000-8000-000000000abc"),
        ),
    );
    assert_error_response(
        &unknown_repo,
        400,
        "invalid_command",
        "default repository must belong to the project",
        Some(json!({"field": "defaultRepoId"})),
        &info.token,
        &[],
    );
    let unknown_project = post_command(
        &info,
        &set_default_repo_command(
            "0190d8f0-0000-7000-8000-000000000304",
            "0190d8f0-0000-7000-8000-000000000abd",
            Some(&repo_a),
        ),
    );
    assert_error_response(
        &unknown_project,
        404,
        "not_found",
        "not found",
        None,
        &info.token,
        &[],
    );

    // Set default emits project_default_repo_changed with project refs only.
    let set_default = post_command(
        &info,
        &set_default_repo_command(
            "0190d8f0-0000-7000-8000-000000000305",
            &project_a,
            Some(&repo_a),
        ),
    );
    assert_eq!(set_default.status, 200, "body: {}", set_default.body_text());
    let set_default_value = set_default.json();
    assert_eq!(
        set_default_value["result"]["type"],
        json!("project_default_repo_changed")
    );
    assert_eq!(
        set_default_value["result"]["content"]["defaultRepoId"],
        json!(repo_a)
    );
    let events = fetch_events(&info, "");
    let default_event = events
        .iter()
        .find(|event| event["type"] == json!("project_default_repo_changed"))
        .expect("project_default_repo_changed event");
    assert_project_only_event_refs(default_event, &project_a);
    assert_keys(&default_event["payload"], &["defaultRepoId", "key"]);
    assert_eq!(default_event["payload"]["key"], json!("ACME"));
    assert_eq!(default_event["payload"]["defaultRepoId"], json!(repo_a));

    // repoId filter excludes project-only default event.
    let repo_a_events = fetch_events(&info, &format!("repoId={repo_a}"));
    assert_eq!(repo_a_events.len(), 1);
    assert_eq!(repo_a_events[0]["type"], json!("repository_created"));

    // Removing the default Repository is refused with structured details.
    let events_before = fetch_events(&info, "").len();
    let remove_default = post_command(
        &info,
        &remove_repository_command("0190d8f0-0000-7000-8000-000000000306", &repo_a),
    );
    assert_error_response(
        &remove_default,
        409,
        "conflict",
        "repository is the project default",
        Some(json!({"repoId": repo_a, "field": "defaultRepoId"})),
        &info.token,
        &[],
    );
    assert_eq!(fetch_events(&info, "").len(), events_before);
    assert!(managed_dir.is_dir());
    assert!(sentinel_path.is_file());
    assert_eq!(fetch_repository_response(&info, &repo_a).status, 200);

    // Clearing the default unlocks removal; clearing again is idempotent.
    let clear_default = post_command(
        &info,
        &set_default_repo_command("0190d8f0-0000-7000-8000-000000000307", &project_a, None),
    );
    assert_eq!(clear_default.status, 200);
    let clear_default_value = clear_default.json();
    assert_eq!(
        clear_default_value["result"]["content"]["defaultRepoId"],
        Value::Null
    );
    let events = fetch_events(&info, "");
    let clear_event = events
        .iter()
        .rev()
        .find(|event| event["type"] == json!("project_default_repo_changed"))
        .expect("cleared default event");
    assert_project_only_event_refs(clear_event, &project_a);
    assert_keys(&clear_event["payload"], &["key"]);
    assert_eq!(clear_event["payload"]["key"], json!("ACME"));
    let event_count_after_clear = events.len();
    let clear_again = post_command(
        &info,
        &set_default_repo_command("0190d8f0-0000-7000-8000-000000000308", &project_a, None),
    );
    assert_eq!(clear_again.status, 200);
    assert_eq!(
        clear_again.json()["result"]["content"]["defaultRepoId"],
        Value::Null
    );
    assert_eq!(fetch_events(&info, "").len(), event_count_after_clear);

    // Remove deletes only the managed directory and preserves user source.
    let remove_id = "0190d8f0-0000-7000-8000-000000000309";
    let remove_response = post_command(&info, &remove_repository_command(remove_id, &repo_a));
    assert_eq!(
        remove_response.status,
        200,
        "body: {}",
        remove_response.body_text()
    );
    let remove_value = remove_response.json();
    assert_eq!(remove_value["result"]["type"], json!("repository_removed"));
    assert_eq!(remove_value["result"]["content"]["id"], json!(repo_a));
    assert_eq!(
        remove_value["result"]["content"]["localPath"],
        json!(repo_a_path.to_str().unwrap())
    );
    assert!(
        !managed_dir.exists(),
        "managed repository dir must be deleted"
    );
    assert_eq!(
        fs::read(&outside_target).expect("outside target"),
        b"outside-keep"
    );
    assert_eq!(
        fs::read(&sentinel_path).expect("source sentinel"),
        b"keep-user-source"
    );
    assert!(repo_a_path.join(".git").is_dir());
    assert!(
        fs::read_dir(home.join("repos"))
            .expect("repos dir")
            .next()
            .is_none()
    );

    let remove_event = fetch_events(&info, "")
        .into_iter()
        .find(|event| event["type"] == json!("repository_removed"))
        .expect("repository_removed event");
    assert_repository_event_refs(&remove_event, &project_a, &repo_a);
    assert_keys(&remove_event["payload"], &["name"]);
    assert_eq!(remove_event["payload"]["name"], json!("repo-a"));

    let list = fetch_repositories_value(&info);
    let listed = list["repositories"].as_array().expect("repositories");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"], json!(repo_b));
    let missing = fetch_repository_response(&info, &repo_a);
    assert_error_response(
        &missing,
        404,
        "not_found",
        "not found",
        None,
        &info.token,
        &[],
    );
    let snapshot_value = fetch_snapshot_value(&info);
    let snapshot: Snapshot = serde_json::from_value(snapshot_value).expect("Snapshot decode");
    let project = snapshot
        .projects
        .iter()
        .find(|project| project.id == project_a)
        .expect("project");
    assert_eq!(project.default_repo_id, None);
    assert!(project.repositories.is_empty());

    // Replaying the remove command returns the stored result idempotently.
    let replay = post_command(&info, &remove_repository_command(remove_id, &repo_a));
    assert_eq!(replay.status, 200);
    assert_eq!(replay.json(), remove_value);

    let remove_unknown = post_command(
        &info,
        &remove_repository_command(
            "0190d8f0-0000-7000-8000-00000000030a",
            "0190d8f0-0000-7000-8000-000000000abc",
        ),
    );
    assert_error_response(
        &remove_unknown,
        404,
        "not_found",
        "not found",
        None,
        &info.token,
        &[],
    );

    drop(guard);
}

#[test]
fn repository_retries_replay_committed_receipts_after_local_state_changes() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let project_id = create_standard_project(&info, "ACME", "Acme");
    let repo_path = sandbox.root().join("acme-app");
    init_repo(&repo_path, "working");
    run_git(&repo_path, &["branch", "release"]);
    let path_text = repo_path.to_str().expect("utf8 repo path").to_string();

    let create_command_id = "0190d8f0-0000-7000-8000-000000000500";
    let create_content = json!({
        "projectId": project_id,
        "name": "acme-app",
        "kind": "local",
        "localPath": path_text
    });
    let created = post_command(
        &info,
        &create_repository_command(create_command_id, create_content.clone()),
    );
    assert_eq!(created.status, 200, "body: {}", created.body_text());
    let created_value = created.json();
    let repo_id = created_value["result"]["content"]["id"]
        .as_str()
        .expect("repo id")
        .to_string();

    let update_command_id = "0190d8f0-0000-7000-8000-000000000501";
    let update_content = json!({
        "repoId": repo_id,
        "name": "acme-app-renamed",
        "integrationBranch": "release",
        "releaseBranch": null,
        "checks": [],
        "githubRequiredChecks": [],
        "riskyPaths": []
    });
    let updated = post_command(
        &info,
        &update_repository_command(update_command_id, update_content.clone()),
    );
    assert_eq!(updated.status, 200, "body: {}", updated.body_text());
    let updated_value = updated.json();
    let events_after_commit = fetch_events(&info, "");

    // Removing the local branch must not turn a committed retry into a
    // missing_branch refusal.
    run_git(&repo_path, &["branch", "-D", "release"]);
    let branch_replay = post_command(
        &info,
        &update_repository_command(update_command_id, update_content.clone()),
    );
    assert_eq!(
        branch_replay.status,
        200,
        "body: {}",
        branch_replay.body_text()
    );
    assert_eq!(branch_replay.json(), updated_value);
    assert_eq!(fetch_events(&info, ""), events_after_commit);

    // Removing the source directory must not turn committed create/update
    // retries into local_path_not_found refusals.
    fs::remove_dir_all(&repo_path).expect("remove local source");
    let source_replay = post_command(
        &info,
        &update_repository_command(update_command_id, update_content.clone()),
    );
    assert_eq!(
        source_replay.status,
        200,
        "body: {}",
        source_replay.body_text()
    );
    assert_eq!(source_replay.json(), updated_value);
    let create_replay = post_command(
        &info,
        &create_repository_command(create_command_id, create_content),
    );
    assert_eq!(
        create_replay.status,
        200,
        "body: {}",
        create_replay.body_text()
    );
    assert_eq!(create_replay.json(), created_value);
    assert_eq!(fetch_events(&info, ""), events_after_commit);

    // A reused command id with a different payload conflicts instead of
    // surfacing a local validation refusal.
    let mut conflicting = update_content;
    conflicting["name"] = json!("different-name");
    let conflict = post_command(
        &info,
        &update_repository_command(update_command_id, conflicting),
    );
    assert_error_response(
        &conflict,
        409,
        "conflict",
        "repository command conflicts with current state",
        None,
        &info.token,
        &[],
    );
    assert_eq!(fetch_events(&info, ""), events_after_commit);
    assert_eq!(
        fetch_repository_response(&info, &repo_id).json(),
        updated_value["result"]["content"].clone()
    );

    drop(guard);
}

#[test]
fn repository_commands_refuse_empty_ids_with_typed_invalid_command() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let project_id = create_standard_project(&info, "ACME", "Acme");
    let baseline_events = fetch_events(&info, "");
    let baseline_repositories = fetch_repositories_value(&info);
    let temp_repo = sandbox.root().join("repo");
    let temp_repo_path = temp_repo.to_str().expect("utf8 temp repo path");
    let cases = [
        (
            create_repository_command(
                "0190d8f0-0000-7000-8000-000000000600",
                json!({
                    "projectId": "",
                    "name": "repo",
                    "kind": "local",
                    "localPath": temp_repo_path
                }),
            ),
            "project id must not be empty",
        ),
        (
            set_default_repo_command("0190d8f0-0000-7000-8000-000000000601", "", Some("repo-1")),
            "project id must not be empty",
        ),
        (
            update_repository_command(
                "0190d8f0-0000-7000-8000-000000000602",
                json!({
                    "repoId": "",
                    "name": "repo",
                    "integrationBranch": "working",
                    "releaseBranch": null,
                    "checks": [],
                    "githubRequiredChecks": [],
                    "riskyPaths": []
                }),
            ),
            "repository id must not be empty",
        ),
        (
            remove_repository_command("0190d8f0-0000-7000-8000-000000000603", ""),
            "repository id must not be empty",
        ),
        (
            set_default_repo_command(
                "0190d8f0-0000-7000-8000-000000000604",
                &project_id,
                Some(""),
            ),
            "repository id must not be empty",
        ),
    ];
    for (body, message) in cases {
        let response = post_command(&info, &body);
        assert_error_response(
            &response,
            400,
            "invalid_command",
            message,
            None,
            &info.token,
            &[],
        );
    }
    assert_eq!(fetch_events(&info, ""), baseline_events);
    assert_eq!(fetch_repositories_value(&info), baseline_repositories);

    drop(guard);
}

#[test]
fn events_repo_filter_validation_and_cross_entity_filtering() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let project_a = create_standard_project(&info, "ACME", "Acme");
    let project_b = create_standard_project(&info, "BETA", "Beta Labs");
    let repo_a_path = sandbox.root().join("repo-a");
    init_repo(&repo_a_path, "working");
    let repo_b_path = sandbox.root().join("repo-b");
    init_repo(&repo_b_path, "working");
    let (repo_a, _) = create_local_repo(&info, &project_a, "repo-a", &repo_a_path);
    let (repo_b, _) = create_local_repo(&info, &project_b, "repo-b", &repo_b_path);

    let update_response = post_command(
        &info,
        &update_repository_command(
            "0190d8f0-0000-7000-8000-000000000400",
            json!({
                "repoId": repo_a,
                "name": "repo-a-renamed",
                "integrationBranch": "working",
                "releaseBranch": null,
                "checks": [],
                "githubRequiredChecks": [],
                "riskyPaths": []
            }),
        ),
    );
    assert_eq!(update_response.status, 200);
    let set_default = post_command(
        &info,
        &set_default_repo_command(
            "0190d8f0-0000-7000-8000-000000000401",
            &project_a,
            Some(&repo_a),
        ),
    );
    assert_eq!(set_default.status, 200);

    let repo_a_events = fetch_events(&info, &format!("repoId={repo_a}"));
    assert_eq!(repo_a_events.len(), 2);
    assert_eq!(repo_a_events[0]["type"], json!("repository_created"));
    assert_eq!(repo_a_events[1]["type"], json!("repository_updated"));
    assert!(repo_a_events.iter().all(|event| {
        event["refs"]["repoId"] == json!(repo_a) && event["refs"]["projectId"] == json!(project_a)
    }));

    let repo_b_events = fetch_events(&info, &format!("repoId={repo_b}"));
    assert_eq!(repo_b_events.len(), 1);
    assert_eq!(repo_b_events[0]["type"], json!("repository_created"));
    assert_eq!(repo_b_events[0]["refs"]["projectId"], json!(project_b));
    assert_eq!(repo_b_events[0]["refs"]["repoId"], json!(repo_b));

    let project_a_events = fetch_events(&info, &format!("projectId={project_a}"));
    assert!(
        project_a_events
            .iter()
            .any(|event| event["type"] == json!("project_default_repo_changed"))
    );
    assert!(
        project_a_events
            .iter()
            .any(|event| event["type"] == json!("repository_created"))
    );

    let seed = fetch_events(&info, "")
        .into_iter()
        .find(|event| event["type"] == json!("project_created"))
        .expect("seed event");
    assert_keys(
        &seed["refs"],
        &["cardId", "droneId", "projectId", "sessionId", "taskId"],
    );

    for query in ["repoId=one&repoId=two", "repoId", "repoId=%zz", "repoId=%"] {
        let response = get_response(&info, &format!("/api/events?afterSeq=0&{query}"));
        assert_error_response(
            &response,
            400,
            "invalid_command",
            "invalid query",
            None,
            &info.token,
            &[],
        );
    }

    drop(guard);
}
