//! Smoke tests for `tessik-cli repo ...` flows and default-repository setup.
//!
//! Fake-hub tests pin exact request sequences, command payloads, result
//! correlation, strict options parsing, and typed refusal rendering. Real-hub
//! tests drive a spawned `tessik-hub` end to end. Output is deterministic and
//! secret-free.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

const CLI_BIN: &str = env!("CARGO_BIN_EXE_tessik-cli");

const PERSONAL_ID: &str = "0190d8f0-0000-7000-8000-000000000001";
const ACME_ID: &str = "0190d8f0-0000-7000-8000-000000000003";
const REPO_ID: &str = "0190d8f0-0000-7000-8000-000000000310";
const GITHUB_REPO_ID: &str = "0190d8f0-0000-7000-8000-000000000311";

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

    fn cli(&self) -> Command {
        let mut cmd = Command::new(CLI_BIN);
        for var in ["XDG_DATA_HOME", "LOCALAPPDATA", "TESSIK_HOME"] {
            cmd.env_remove(var);
        }
        cmd.env("TESSIK_HOME", &self.home);
        cmd.env("HOME", &self.fake_home);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut cmd = self.cli();
        cmd.args(args);
        cmd.output().expect("run tessik-cli")
    }

    fn write_hub_json(&self, contents: &str) {
        fs::create_dir_all(&self.home).expect("create temp home");
        fs::write(self.home.join("hub.json"), contents).expect("write hub.json");
    }

    fn home(&self) -> &Path {
        &self.home
    }

    fn fake_home(&self) -> &Path {
        &self.fake_home
    }
}

fn hub_binary() -> PathBuf {
    let exe = std::env::current_exe().expect("current test executable path");
    let name = format!("tessik-hub{}", std::env::consts::EXE_SUFFIX);
    let mut dir = exe.parent();
    while let Some(current) = dir {
        let candidate = current.join(&name);
        if candidate.is_file() {
            return candidate;
        }
        dir = current.parent();
    }
    panic!(
        "missing tessik-hub binary {name} next to test profile; build it first with `cargo build -p tessik-hub`"
    );
}

struct HubProcess {
    child: Option<Child>,
}

impl Drop for HubProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct RealHub {
    _process: HubProcess,
    token: String,
}

fn spawn_hub(sandbox: &Sandbox) -> RealHub {
    let mut cmd = Command::new(hub_binary());
    for var in [
        "TESSIK_HUB_NAME",
        "TESSIK_PORT",
        "TESSIK_DEV_ORIGIN",
        "XDG_DATA_HOME",
        "LOCALAPPDATA",
        "TESSIK_HOME",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("TESSIK_HOME", sandbox.home());
    cmd.env("HOME", sandbox.fake_home());
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawn tessik-hub");
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let hub_json_path = sandbox.home().join("hub.json");
    let (port, token) = loop {
        if let Ok(bytes) = fs::read(&hub_json_path)
            && let Some(parsed) = parse_hub_json(&bytes)
        {
            break parsed;
        }
        if let Some(status) = child.try_wait().expect("poll hub process") {
            let stderr = read_pipe(child.stderr.take());
            let stdout = read_pipe(child.stdout.take());
            panic!(
                "hub exited before writing usable hub.json: {status}\nstderr: {}\nstdout: {}",
                String::from_utf8_lossy(&stderr),
                String::from_utf8_lossy(&stdout)
            );
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("timed out waiting for hub.json");
        }
        thread::sleep(Duration::from_millis(10));
    };

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let serve_deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            break;
        }
        if let Some(status) = child.try_wait().expect("poll hub process") {
            let stderr = read_pipe(child.stderr.take());
            let stdout = read_pipe(child.stdout.take());
            panic!(
                "hub exited before serving on port {port}: {status}\nstderr: {}\nstdout: {}",
                String::from_utf8_lossy(&stderr),
                String::from_utf8_lossy(&stdout)
            );
        }
        if Instant::now() >= serve_deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("timed out waiting for hub to listen on port {port}");
        }
        thread::sleep(Duration::from_millis(10));
    }

    RealHub {
        _process: HubProcess { child: Some(child) },
        token,
    }
}

fn parse_hub_json(bytes: &[u8]) -> Option<(u16, String)> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let object = value.as_object()?;
    if object.len() != 2 {
        return None;
    }
    let base_url = object.get("baseUrl")?.as_str()?;
    let token = object.get("token")?.as_str()?.to_string();
    let port_text = base_url.strip_prefix("http://127.0.0.1:")?;
    let port: u16 = port_text.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some((port, token))
}

fn read_pipe<R: Read>(pipe: Option<R>) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut out);
    }
    out
}

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RecordedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    fn json_body(&self) -> Value {
        serde_json::from_slice(&self.body).expect("recorded request JSON body")
    }
}

type FakeHandler = Arc<dyn Fn(&RecordedRequest) -> Vec<u8> + Send + Sync>;

struct FakeServer {
    port: u16,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> Vec<u8> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake loopback server");
        let port = listener.local_addr().expect("server local addr").port();
        listener
            .set_nonblocking(true)
            .expect("set fake listener nonblocking");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let handler: FakeHandler = Arc::new(handler);

        let thread_requests = Arc::clone(&requests);
        let thread_shutdown = Arc::clone(&shutdown);
        let handle = thread::spawn(move || {
            while !thread_shutdown.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let Some(request) = read_recorded_request(&stream) else {
                            continue;
                        };
                        let response = handler(&request);
                        thread_requests
                            .lock()
                            .unwrap_or_else(|err| err.into_inner())
                            .push(request);
                        write_fake_response(stream, &response);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            requests,
            shutdown,
            handle: Some(handle),
        }
    }

    fn port(&self) -> u16 {
        self.port
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_recorded_request(stream: &TcpStream) -> Option<RecordedRequest> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let reader_stream = stream.try_clone().ok()?;
    let mut reader = BufReader::new(reader_stream);
    let mut line = Vec::new();
    if reader.read_until(b'\n', &mut line).ok()? == 0 {
        return None;
    }
    let request_line = String::from_utf8(line).ok()?;
    let mut parts = request_line.trim_end_matches(['\r', '\n']).split(' ');
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let _version = parts.next()?;

    let mut headers = Vec::new();
    let mut total = 0usize;
    loop {
        let mut line = Vec::new();
        let read = reader.read_until(b'\n', &mut line).ok()?;
        if read == 0 {
            return None;
        }
        total += read;
        if total > 64 * 1024 {
            return None;
        }
        let text = String::from_utf8(line).ok()?;
        let trimmed = text.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        let (name, value) = trimmed.split_once(':')?;
        headers.push((name.trim().to_string(), value.trim().to_string()));
    }

    let content_length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).ok()?;
    }

    Some(RecordedRequest {
        method,
        path,
        headers,
        body,
    })
}

fn write_fake_response(mut stream: TcpStream, response: &[u8]) {
    let _ = stream.write_all(response);
    let _ = stream.flush();
}

fn http_json(status: u16, value: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(value).expect("serialize fake response");
    http_bytes(status, "application/json", &body)
}

fn http_bytes(status: u16, content_type: &str, body: &[u8]) -> Vec<u8> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        426 => "Upgrade Required",
        500 => "Internal Server Error",
        _ => "Status",
    };
    let mut response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    response.extend_from_slice(body);
    response
}

fn write_hub_json_for(sandbox: &Sandbox, base_url: &str, token: &str) {
    let contents = json!({"baseUrl": base_url, "token": token}).to_string();
    sandbox.write_hub_json(&contents);
}

fn meta_ok() -> Vec<u8> {
    http_json(
        200,
        &json!({
            "hubName": "Fake Hub",
            "protocolVersion": "1.2.3"
        }),
    )
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Build a contract `CommandResponse` echoing `commandId` with the given
/// adjacent-tagged result.
fn command_response(command_id: &str, result_type: &str, content: Value) -> Value {
    json!({
        "commandId": command_id,
        "result": {"type": result_type, "content": content}
    })
}

/// Echo-handler factory: reply to `/api/meta` and `/api/commands` with the
/// supplied result template, correlating the echoed command id.
fn commands_echoing(
    result_type: &'static str,
    result_content: Value,
) -> impl Fn(&RecordedRequest) -> Vec<u8> + Send + Sync + 'static {
    move |request: &RecordedRequest| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => {
            let body = request.json_body();
            let command_id = body["commandId"].as_str().expect("commandId").to_string();
            http_json(
                200,
                &command_response(&command_id, result_type, result_content.clone()),
            )
        }
        _ => http_json(
            404,
            &json!({"error": {"code": "not_found", "message": "not found", "retryable": false}}),
        ),
    }
}

/// Assert a CLI-generated command id is a canonical lowercase hyphenated
/// UUIDv7 (version nibble 7, RFC 4122 variant nibble).
fn assert_uuid_v7(text: &str) {
    assert_eq!(text.len(), 36, "command id length: {text}");
    let chars: Vec<char> = text.chars().collect();
    for position in [8usize, 13, 18, 23] {
        assert_eq!(chars[position], '-', "command id dashes: {text}");
    }
    for (index, ch) in chars.iter().enumerate() {
        if [8, 13, 18, 23].contains(&index) {
            continue;
        }
        assert!(
            ch.is_ascii_digit() || ('a'..='f').contains(ch),
            "hex char: {text}"
        );
    }
    assert_eq!(chars[14], '7', "command id must be UUIDv7: {text}");
    assert!(
        matches!(chars[19], '8' | '9' | 'a' | 'b'),
        "command id variant nibble: {text}"
    );
}

/// Envelope factory carrying optional safe structured details.
fn error_envelope(status_body: Value) -> Value {
    json!({ "error": status_body })
}

fn refusal_response(
    status: u16,
    code: &str,
    message_marker: &str,
    details: Option<Value>,
) -> Vec<u8> {
    let mut body = json!({
        "code": code,
        "message": format!("{code} refusal {message_marker}"),
        "retryable": false
    });
    if let Some(details) = details {
        body["details"] = details;
    }
    http_json(status, &error_envelope(body))
}

fn local_repo_json(id: &str) -> Value {
    json!({
        "id": id,
        "projectId": ACME_ID,
        "name": "acme-app",
        "kind": "local",
        "localPath": "/home/citizen/projects/acme-app",
        "integrationBranch": "working",
        "releaseBranch": null,
        "checks": [{"name": "unit", "command": "cargo test -p acme-core"}],
        "githubRequiredChecks": [],
        "riskyPaths": [".github/workflows/**", "**/migrations/**"]
    })
}

fn github_repo_json(id: &str) -> Value {
    json!({
        "id": id,
        "projectId": ACME_ID,
        "name": "acme-app-github",
        "kind": "github",
        "githubSlug": "acme/acme-app",
        "githubRemoteUrl": "https://github.com/acme/acme-app.git",
        "integrationBranch": "working",
        "releaseBranch": "main",
        "checks": [],
        "githubRequiredChecks": ["CI / build"],
        "riskyPaths": []
    })
}

/// Canonical non-secret fact block printed for one Repository.
#[allow(clippy::too_many_arguments)]
fn repository_block(
    id: &str,
    project_id: &str,
    name: &str,
    kind: &str,
    github_slug: Option<&str>,
    github_remote_url: Option<&str>,
    local_path: Option<&str>,
    integration_branch: &str,
    release_branch: Option<&str>,
    checks: &str,
    github_required_checks: &str,
    risky_paths: &str,
) -> String {
    let mut block = format!(
        "id: {id}\nprojectId: {project_id}\nname: {name}\nkind: {kind}\ngithubSlug: {}\ngithubRemoteUrl: {}\n",
        github_slug.unwrap_or("null"),
        github_remote_url.unwrap_or("null"),
    );
    if let Some(local_path) = local_path {
        block.push_str(&format!("localPath: {local_path}\n"));
    }
    block.push_str(&format!(
        "integrationBranch: {integration_branch}\nreleaseBranch: {}\nchecks: {checks}\ngithubRequiredChecks: {github_required_checks}\nriskyPaths: {risky_paths}\n",
        release_branch.unwrap_or("null"),
    ));
    block
}

fn local_repository_block(id: &str) -> String {
    repository_block(
        id,
        ACME_ID,
        "acme-app",
        "local",
        None,
        None,
        Some("/home/citizen/projects/acme-app"),
        "working",
        None,
        r#"[{"name":"unit","command":"cargo test -p acme-core"}]"#,
        "[]",
        r#"[".github/workflows/**","**/migrations/**"]"#,
    )
}

fn github_repository_block(id: &str) -> String {
    repository_block(
        id,
        ACME_ID,
        "acme-app-github",
        "github",
        Some("acme/acme-app"),
        Some("https://github.com/acme/acme-app.git"),
        None,
        "working",
        Some("main"),
        "[]",
        r#"["CI / build"]"#,
        "[]",
    )
}

#[test]
fn repo_list_against_fake_hub_prints_blocks_after_meta_gate() {
    let sandbox = Sandbox::new();
    let marker = format!("repo_list_token_marker_{}", std::process::id());
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/repositories" => http_json(
            200,
            &json!({
                "repositories": [local_repo_json(REPO_ID), github_repo_json(GITHUB_REPO_ID)]
            }),
        ),
        _ => http_json(
            404,
            &json!({"error": {"code": "not_found", "message": "not found", "retryable": false}}),
        ),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run(&["repo", "list"]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        format!(
            "{}\n{}",
            local_repository_block(REPO_ID),
            github_repository_block(GITHUB_REPO_ID)
        )
    );
    assert!(!stdout.contains(&marker), "stdout leaked token");
    assert!(!stderr.contains(&marker), "stderr leaked token");

    let requests = server.requests();
    assert_eq!(
        requests.len(),
        2,
        "expected meta then repositories requests"
    );
    let host = format!("127.0.0.1:{}", server.port());
    let meta = &requests[0];
    assert_eq!(meta.method, "GET");
    assert_eq!(meta.path, "/api/meta");
    assert_eq!(meta.header("host"), Some(host.as_str()));
    assert!(
        meta.header("authorization").is_none(),
        "meta must be unauthenticated"
    );

    let list = &requests[1];
    assert_eq!(list.method, "GET");
    assert_eq!(list.path, "/api/repositories");
    assert_eq!(list.header("host"), Some(host.as_str()));
    assert!(list.header("origin").is_none(), "must not send Origin");
    assert_eq!(
        list.header("authorization"),
        Some(format!("Bearer {marker}").as_str())
    );
    assert_eq!(list.header_values("authorization").len(), 1);
    drop(server);
}

#[test]
fn missing_branch_envelope_maps_with_safe_details() {
    let sandbox = Sandbox::new();
    let marker = "MISSING_BRANCH_SECRET_MARKER";
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => refusal_response(
            409,
            "missing_branch",
            marker,
            Some(json!({"repoId": REPO_ID, "branch": "release"})),
        ),
        _ => unreachable!(),
    });
    write_hub_json_for(
        &sandbox,
        &server.base_url(),
        &format!("missing_branch_token_{marker}"),
    );

    let output = sandbox.run(&["project", "update", ACME_ID, "Clash"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stdout_of(&output).is_empty(),
        "refusals must not write stdout"
    );
    let stderr = stderr_of(&output);
    assert_eq!(
        stderr,
        format!(
            "missing_branch: repository branch does not exist [repoId={REPO_ID} branch=release]\n"
        )
    );
    assert!(
        !stderr.contains(marker),
        "envelope message leaked: {stderr}"
    );
    assert!(
        !stderr.contains("missing_branch_token"),
        "token leaked: {stderr}"
    );
    drop(server);
}

#[test]
fn repo_add_without_options_posts_minimal_local_create_payload() {
    let sandbox = Sandbox::new();
    let marker = format!("repo_add_token_marker_{}", std::process::id());
    let server = FakeServer::start(commands_echoing(
        "repository_created",
        local_repo_json(REPO_ID),
    ));
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let upper_project_id = ACME_ID.to_ascii_uppercase();
    let output = sandbox.run(&[
        "repo",
        "add",
        &upper_project_id,
        "acme-app",
        "/home/citizen/projects/acme-app",
    ]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(stdout, local_repository_block(REPO_ID));
    assert!(!stdout.contains(&marker), "stdout leaked token");

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "expected meta then commands requests");
    let host = format!("127.0.0.1:{}", server.port());
    let post = &requests[1];
    assert_eq!(post.method, "POST");
    assert_eq!(post.path, "/api/commands");
    assert_eq!(post.header("host"), Some(host.as_str()));
    assert!(post.header("origin").is_none(), "must not send Origin");
    assert_eq!(post.header("content-type"), Some("application/json"));
    assert_eq!(
        post.header("authorization"),
        Some(format!("Bearer {marker}").as_str())
    );

    let body = post.json_body();
    let command_id = body["commandId"].as_str().expect("commandId");
    assert_uuid_v7(command_id);
    assert_eq!(
        body,
        json!({
            "commandId": command_id,
            "command": {
                "type": "create_repository",
                "content": {
                    "projectId": ACME_ID,
                    "name": "acme-app",
                    "kind": "local",
                    "localPath": "/home/citizen/projects/acme-app"
                }
            }
        })
    );
    drop(server);
}

#[test]
fn repo_add_with_options_posts_exact_create_payload() {
    let sandbox = Sandbox::new();
    let result = json!({
        "id": REPO_ID,
        "projectId": ACME_ID,
        "name": "acme-app",
        "kind": "local",
        "localPath": "/home/citizen/projects/acme-app",
        "integrationBranch": "main",
        "releaseBranch": "release",
        "checks": [
            {"name": "unit", "command": "cargo test"},
            {"name": "lint", "command": "cargo clippy"}
        ],
        "githubRequiredChecks": ["CI / build"],
        "riskyPaths": [".github/workflows/**"]
    });
    let server = FakeServer::start(commands_echoing("repository_created", result));
    write_hub_json_for(&sandbox, &server.base_url(), "add_options_token");

    let options = r#"{"integrationBranch":"main","releaseBranch":"release","checks":[{"name":"unit","command":"cargo test"},{"name":"lint","command":"cargo clippy"}],"githubRequiredChecks":["CI / build"],"riskyPaths":[".github/workflows/**"]}"#;
    let output = sandbox.run(&[
        "repo",
        "add",
        ACME_ID,
        "acme-app",
        "/home/citizen/projects/acme-app",
        options,
    ]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        repository_block(
            REPO_ID,
            ACME_ID,
            "acme-app",
            "local",
            None,
            None,
            Some("/home/citizen/projects/acme-app"),
            "main",
            Some("release"),
            r#"[{"name":"unit","command":"cargo test"},{"name":"lint","command":"cargo clippy"}]"#,
            r#"["CI / build"]"#,
            r#"[".github/workflows/**"]"#,
        )
    );

    let posts: Vec<RecordedRequest> = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/commands")
        .collect();
    assert_eq!(posts.len(), 1);
    let body = posts[0].json_body();
    let command_id = body["commandId"].as_str().expect("commandId");
    assert_uuid_v7(command_id);
    assert_eq!(
        body,
        json!({
            "commandId": command_id,
            "command": {
                "type": "create_repository",
                "content": {
                    "projectId": ACME_ID,
                    "name": "acme-app",
                    "kind": "local",
                    "localPath": "/home/citizen/projects/acme-app",
                    "integrationBranch": "main",
                    "releaseBranch": "release",
                    "checks": [
                        {"name": "unit", "command": "cargo test"},
                        {"name": "lint", "command": "cargo clippy"}
                    ],
                    "githubRequiredChecks": ["CI / build"],
                    "riskyPaths": [".github/workflows/**"]
                }
            }
        })
    );
    drop(server);
}

#[test]
fn repo_add_rejects_malformed_ids_and_options_without_requests() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(|_| {
        http_json(
            500,
            &json!({"error": {"code": "internal", "message": "unused", "retryable": false}}),
        )
    });
    write_hub_json_for(&sandbox, &server.base_url(), "add_usage_token");

    let unknown_marker = "OPTIONS_ARGV_SECRET_MARKER";
    let cases: Vec<Vec<&str>> = vec![
        vec!["repo", "add", "bad-id", "acme-app", "/tmp/acme-app"],
        vec![
            "repo",
            "add",
            ACME_ID,
            "acme-app",
            "/tmp/acme-app",
            "{not json OPTIONS_ARGV_SECRET_MARKER",
        ],
        vec!["repo", "add", ACME_ID, "acme-app", "/tmp/acme-app", "[]"],
        vec![
            "repo",
            "add",
            ACME_ID,
            "acme-app",
            "/tmp/acme-app",
            "\"text\"",
        ],
        vec![
            "repo",
            "add",
            ACME_ID,
            "acme-app",
            "/tmp/acme-app",
            r#"{"unknown":"OPTIONS_ARGV_SECRET_MARKER"}"#,
        ],
        vec![
            "repo",
            "add",
            ACME_ID,
            "acme-app",
            "/tmp/acme-app",
            r#"{"integrationBranch":5}"#,
        ],
        vec![
            "repo",
            "add",
            ACME_ID,
            "acme-app",
            "/tmp/acme-app",
            r#"{"releaseBranch":5}"#,
        ],
        vec![
            "repo",
            "add",
            ACME_ID,
            "acme-app",
            "/tmp/acme-app",
            r#"{"checks":"nope"}"#,
        ],
        vec![
            "repo",
            "add",
            ACME_ID,
            "acme-app",
            "/tmp/acme-app",
            r#"{"checks":[{"name":"unit"}]}"#,
        ],
        vec![
            "repo",
            "add",
            ACME_ID,
            "acme-app",
            "/tmp/acme-app",
            r#"{"checks":[{"name":"unit","command":"x","extra":"OPTIONS_ARGV_SECRET_MARKER"}]}"#,
        ],
        vec![
            "repo",
            "add",
            ACME_ID,
            "acme-app",
            "/tmp/acme-app",
            r#"{"githubRequiredChecks":[1]}"#,
        ],
        vec![
            "repo",
            "add",
            ACME_ID,
            "acme-app",
            "/tmp/acme-app",
            r#"{"riskyPaths":"src/**"}"#,
        ],
    ];

    for args in cases {
        let output = sandbox.run(&args);
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(stdout_of(&output).is_empty(), "{args:?} wrote stdout");
        assert!(stderr.starts_with("invalid_usage: "), "{args:?}: {stderr}");
        assert!(
            !stderr.contains(unknown_marker),
            "{args:?} echoed raw options argv: {stderr}"
        );
    }
    assert!(
        server.requests().is_empty(),
        "usage errors must not touch the Hub"
    );
    drop(server);
}

#[test]
fn repo_show_fetches_detail_by_canonical_id_and_prints_local_path() {
    let sandbox = Sandbox::new();
    let marker = format!("repo_show_token_marker_{}", std::process::id());
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        path if path == format!("/api/repositories/{REPO_ID}") => {
            http_json(200, &local_repo_json(REPO_ID))
        }
        path if path == format!("/api/repositories/{GITHUB_REPO_ID}") => {
            http_json(200, &github_repo_json(GITHUB_REPO_ID))
        }
        _ => http_json(
            404,
            &json!({"error": {"code": "not_found", "message": "not found", "retryable": false}}),
        ),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let upper_id = REPO_ID.to_ascii_uppercase();
    let output = sandbox.run(&["repo", "show", &upper_id]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(stdout, local_repository_block(REPO_ID));
    assert!(stdout.contains("localPath: /home/citizen/projects/acme-app\n"));
    assert!(!stdout.contains(&marker), "stdout leaked token");

    let github_output = sandbox.run(&["repo", "show", GITHUB_REPO_ID]);
    let github_stdout = stdout_of(&github_output);
    assert_eq!(
        github_output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&github_output)
    );
    assert_eq!(github_stdout, github_repository_block(GITHUB_REPO_ID));
    assert!(
        !github_stdout.contains("localPath:"),
        "github detail must omit localPath: {github_stdout}"
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 4, "expected two meta and two GET pairs");
    let host = format!("127.0.0.1:{}", server.port());
    let local_get = &requests[1];
    assert_eq!(local_get.method, "GET");
    assert_eq!(local_get.path, format!("/api/repositories/{REPO_ID}"));
    assert_eq!(local_get.header("host"), Some(host.as_str()));
    assert!(local_get.header("origin").is_none(), "must not send Origin");
    assert_eq!(
        local_get.header("authorization"),
        Some(format!("Bearer {marker}").as_str())
    );
    assert_eq!(requests[2].path, "/api/meta");
    let github_get = &requests[3];
    assert_eq!(github_get.method, "GET");
    assert_eq!(
        github_get.path,
        format!("/api/repositories/{GITHUB_REPO_ID}")
    );
    drop(server);
}

#[test]
fn repo_update_posts_full_replacement_payload_with_explicit_null_release_branch() {
    let sandbox = Sandbox::new();
    let result = json!({
        "id": REPO_ID,
        "projectId": ACME_ID,
        "name": "acme-app-renamed",
        "kind": "local",
        "localPath": "/home/citizen/projects/acme-app",
        "integrationBranch": "main",
        "releaseBranch": null,
        "checks": [{"name": "ci", "command": "cargo test --all"}],
        "githubRequiredChecks": ["CI / build"],
        "riskyPaths": ["docs/**"]
    });
    let server = FakeServer::start(commands_echoing("repository_updated", result));
    write_hub_json_for(&sandbox, &server.base_url(), "update_repo_token");

    let options = r#"{"name":"acme-app-renamed","integrationBranch":"main","releaseBranch":null,"checks":[{"name":"ci","command":"cargo test --all"}],"githubRequiredChecks":["CI / build"],"riskyPaths":["docs/**"]}"#;
    let upper_id = REPO_ID.to_ascii_uppercase();
    let output = sandbox.run(&["repo", "update", &upper_id, options]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        repository_block(
            REPO_ID,
            ACME_ID,
            "acme-app-renamed",
            "local",
            None,
            None,
            Some("/home/citizen/projects/acme-app"),
            "main",
            None,
            r#"[{"name":"ci","command":"cargo test --all"}]"#,
            r#"["CI / build"]"#,
            r#"["docs/**"]"#,
        )
    );

    let posts: Vec<RecordedRequest> = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/commands")
        .collect();
    assert_eq!(posts.len(), 1);
    let body = posts[0].json_body();
    let command_id = body["commandId"].as_str().expect("commandId");
    assert_uuid_v7(command_id);
    let command = &body["command"];
    assert_eq!(command["type"], "update_repository");
    assert!(command["content"].get("releaseBranch").is_some());
    assert!(command["content"]["releaseBranch"].is_null());
    assert_eq!(
        command["content"],
        json!({
            "repoId": REPO_ID,
            "name": "acme-app-renamed",
            "integrationBranch": "main",
            "releaseBranch": null,
            "checks": [{"name": "ci", "command": "cargo test --all"}],
            "githubRequiredChecks": ["CI / build"],
            "riskyPaths": ["docs/**"]
        })
    );
    drop(server);
}

#[test]
fn repo_update_rejects_malformed_ids_and_options_without_requests() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(|_| {
        http_json(
            500,
            &json!({"error": {"code": "internal", "message": "unused", "retryable": false}}),
        )
    });
    write_hub_json_for(&sandbox, &server.base_url(), "update_repo_usage_token");

    let valid = r#"{"name":"acme-app","integrationBranch":"main","releaseBranch":null,"checks":[],"githubRequiredChecks":[],"riskyPaths":[]}"#;
    let marker = "UPDATE_OPTIONS_ARGV_MARKER";
    let cases: Vec<Vec<&str>> = vec![
        vec!["repo", "update", "bad-id", valid],
        vec![
            "repo",
            "update",
            REPO_ID,
            "{not json UPDATE_OPTIONS_ARGV_MARKER",
        ],
        vec!["repo", "update", REPO_ID, "[]"],
        vec![
            "repo",
            "update",
            REPO_ID,
            r#"{"name":"acme-app","integrationBranch":"main","releaseBranch":null,"checks":[],"githubRequiredChecks":[],"riskyPaths":[],"extra":"UPDATE_OPTIONS_ARGV_MARKER"}"#,
        ],
        vec![
            "repo",
            "update",
            REPO_ID,
            r#"{"name":"acme-app","integrationBranch":"main","checks":[],"githubRequiredChecks":[],"riskyPaths":[]}"#,
        ],
        vec![
            "repo",
            "update",
            REPO_ID,
            r#"{"name":"acme-app","integrationBranch":"main","releaseBranch":null,"githubRequiredChecks":[],"riskyPaths":[]}"#,
        ],
        vec![
            "repo",
            "update",
            REPO_ID,
            r#"{"integrationBranch":"main","releaseBranch":null,"checks":[],"githubRequiredChecks":[],"riskyPaths":[]}"#,
        ],
        vec![
            "repo",
            "update",
            REPO_ID,
            r#"{"name":5,"integrationBranch":"main","releaseBranch":null,"checks":[],"githubRequiredChecks":[],"riskyPaths":[]}"#,
        ],
        vec![
            "repo",
            "update",
            REPO_ID,
            r#"{"name":"acme-app","integrationBranch":null,"releaseBranch":null,"checks":[],"githubRequiredChecks":[],"riskyPaths":[]}"#,
        ],
        vec![
            "repo",
            "update",
            REPO_ID,
            r#"{"name":"acme-app","integrationBranch":"main","releaseBranch":5,"checks":[],"githubRequiredChecks":[],"riskyPaths":[]}"#,
        ],
        vec![
            "repo",
            "update",
            REPO_ID,
            r#"{"name":"acme-app","integrationBranch":"main","releaseBranch":null,"checks":null,"githubRequiredChecks":[],"riskyPaths":[]}"#,
        ],
        vec![
            "repo",
            "update",
            REPO_ID,
            r#"{"name":"acme-app","integrationBranch":"main","releaseBranch":null,"checks":[],"githubRequiredChecks":[1],"riskyPaths":[]}"#,
        ],
        vec![
            "repo",
            "update",
            REPO_ID,
            r#"{"name":"acme-app","integrationBranch":"main","releaseBranch":null,"checks":[],"githubRequiredChecks":[],"riskyPaths":"src/**"}"#,
        ],
        vec![
            "repo",
            "update",
            REPO_ID,
            r#"{"name":"acme-app","integrationBranch":"main","releaseBranch":null,"checks":[{"name":"unit","command":"x","extra":"UPDATE_OPTIONS_ARGV_MARKER"}],"githubRequiredChecks":[],"riskyPaths":[]}"#,
        ],
    ];

    for args in cases {
        let output = sandbox.run(&args);
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(stdout_of(&output).is_empty(), "{args:?} wrote stdout");
        assert!(stderr.starts_with("invalid_usage: "), "{args:?}: {stderr}");
        assert!(
            !stderr.contains(marker),
            "{args:?} echoed raw options argv: {stderr}"
        );
    }
    assert!(
        server.requests().is_empty(),
        "usage errors must not touch the Hub"
    );
    drop(server);
}

#[test]
fn repo_remove_posts_repo_id_only_and_prints_removed_block() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(commands_echoing(
        "repository_removed",
        local_repo_json(REPO_ID),
    ));
    write_hub_json_for(&sandbox, &server.base_url(), "remove_repo_token");

    let upper_id = REPO_ID.to_ascii_uppercase();
    let output = sandbox.run(&["repo", "remove", &upper_id]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(stdout, local_repository_block(REPO_ID));

    let posts: Vec<RecordedRequest> = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/commands")
        .collect();
    assert_eq!(posts.len(), 1);
    let body = posts[0].json_body();
    let command_id = body["commandId"].as_str().expect("commandId");
    assert_uuid_v7(command_id);
    assert_eq!(
        body,
        json!({
            "commandId": command_id,
            "command": {
                "type": "remove_repository",
                "content": {"repoId": REPO_ID}
            }
        })
    );
    drop(server);
}

fn acme_project_json_with_default(id: &str, default_repo_id: Option<&str>) -> Value {
    json!({
        "id": id,
        "key": "ACME",
        "name": "Acme Operations",
        "kind": "standard",
        "autonomy": "open_pr",
        "defaultRepoId": default_repo_id,
        "createdAt": "2026-12-30T09:00:00.000Z",
        "updatedAt": "2026-12-30T09:00:00.000Z",
        "curvedBaseUrl": null,
        "curvedProjectKey": null
    })
}

fn acme_project_block(id: &str, default_repo_id: Option<&str>) -> String {
    format!(
        "key: ACME\nname: Acme Operations\nkind: standard\nautonomy: open_pr\nid: {id}\ndefaultRepoId: {}\ncurvedBaseUrl: null\ncurvedProjectKey: null\n",
        default_repo_id.unwrap_or("null"),
    )
}

#[test]
fn project_set_default_repo_posts_set_and_clear_payloads() {
    let sandbox = Sandbox::new();

    let server = FakeServer::start(commands_echoing(
        "project_default_repo_changed",
        acme_project_json_with_default(ACME_ID, Some(REPO_ID)),
    ));
    write_hub_json_for(&sandbox, &server.base_url(), "set_default_repo_token");
    let upper_repo_id = REPO_ID.to_ascii_uppercase();
    let set_output = sandbox.run(&["project", "set-default-repo", ACME_ID, &upper_repo_id]);
    let set_stdout = stdout_of(&set_output);
    let set_stderr = stderr_of(&set_output);
    assert_eq!(set_output.status.code(), Some(0), "stderr: {set_stderr}");
    assert_eq!(set_stderr, "");
    assert_eq!(set_stdout, acme_project_block(ACME_ID, Some(REPO_ID)));

    let posts: Vec<RecordedRequest> = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/commands")
        .collect();
    assert_eq!(posts.len(), 1);
    let set_body = posts[0].json_body();
    let set_command_id = set_body["commandId"].as_str().expect("commandId");
    assert_uuid_v7(set_command_id);
    assert_eq!(
        set_body,
        json!({
            "commandId": set_command_id,
            "command": {
                "type": "set_project_default_repo",
                "content": {"projectId": ACME_ID, "repoId": REPO_ID}
            }
        })
    );
    drop(server);

    let server = FakeServer::start(commands_echoing(
        "project_default_repo_changed",
        acme_project_json_with_default(ACME_ID, None),
    ));
    write_hub_json_for(&sandbox, &server.base_url(), "clear_default_repo_token");
    let clear_output = sandbox.run(&["project", "set-default-repo", ACME_ID]);
    let clear_stdout = stdout_of(&clear_output);
    let clear_stderr = stderr_of(&clear_output);
    assert_eq!(
        clear_output.status.code(),
        Some(0),
        "stderr: {clear_stderr}"
    );
    assert_eq!(clear_stderr, "");
    assert_eq!(clear_stdout, acme_project_block(ACME_ID, None));

    let posts: Vec<RecordedRequest> = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/commands")
        .collect();
    assert_eq!(posts.len(), 1);
    let clear_body = posts[0].json_body();
    let clear_command_id = clear_body["commandId"].as_str().expect("commandId");
    assert_uuid_v7(clear_command_id);
    assert_eq!(
        clear_body,
        json!({
            "commandId": clear_command_id,
            "command": {
                "type": "set_project_default_repo",
                "content": {"projectId": ACME_ID}
            }
        })
    );
    drop(server);
}

#[test]
fn repo_commands_and_default_repo_reject_malformed_ids_without_requests() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(|_| {
        http_json(
            500,
            &json!({"error": {"code": "internal", "message": "unused", "retryable": false}}),
        )
    });
    write_hub_json_for(&sandbox, &server.base_url(), "malformed_ids_token");

    let valid_update = r#"{"name":"acme-app","integrationBranch":"main","releaseBranch":null,"checks":[],"githubRequiredChecks":[],"riskyPaths":[]}"#;
    let cases: [&[&str]; 5] = [
        &["repo", "show", "bad-id"],
        &["repo", "update", "bad-id", valid_update],
        &["repo", "remove", "bad-id"],
        &["project", "set-default-repo", "bad-id"],
        &["project", "set-default-repo", ACME_ID, "bad-repo-id"],
    ];
    for args in cases {
        let output = sandbox.run(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(stdout_of(&output).is_empty(), "{args:?} wrote stdout");
        assert!(
            stderr_of(&output).starts_with("invalid_usage: "),
            "{args:?}: {}",
            stderr_of(&output)
        );
    }
    assert!(
        server.requests().is_empty(),
        "usage errors must not touch the Hub"
    );
    drop(server);
}

#[test]
fn repo_refusals_print_stable_codes_with_safe_details_and_no_secrets() {
    let sandbox = Sandbox::new();
    let marker = "REPO_REFUSAL_ENVELOPE_SECRET_MARKER";
    let token = format!("repo_refusal_token_{marker}");

    // Missing branch on a repository update renders repoId then branch.
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => refusal_response(
            409,
            "missing_branch",
            marker,
            Some(json!({"repoId": REPO_ID, "branch": "release"})),
        ),
        _ => unreachable!(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &token);
    let valid_update = r#"{"name":"acme-app","integrationBranch":"main","releaseBranch":"release","checks":[],"githubRequiredChecks":[],"riskyPaths":[]}"#;
    let output = sandbox.run(&["repo", "update", REPO_ID, valid_update]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stdout_of(&output).is_empty(),
        "refusals must not write stdout"
    );
    let stderr = stderr_of(&output);
    assert_eq!(
        stderr,
        format!(
            "missing_branch: repository branch does not exist [repoId={REPO_ID} branch=release]\n"
        )
    );
    assert!(
        !stderr.contains(marker),
        "envelope message leaked: {stderr}"
    );
    assert!(!stderr.contains(&token), "token leaked: {stderr}");
    drop(server);

    // Personal Project repository mutation is locked with field=repository.
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => refusal_response(
            409,
            "personal_project_locked",
            marker,
            Some(json!({"field": "repository"})),
        ),
        _ => unreachable!(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &token);
    let output = sandbox.run(&["repo", "remove", REPO_ID]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert_eq!(
        stderr_of(&output),
        "personal_project_locked: personal project settings are locked [field=repository]\n"
    );
    drop(server);

    // Personal Project default-repository change is locked with field=defaultRepoId.
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => refusal_response(
            409,
            "personal_project_locked",
            marker,
            Some(json!({"field": "defaultRepoId"})),
        ),
        _ => unreachable!(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &token);
    let output = sandbox.run(&["project", "set-default-repo", PERSONAL_ID, REPO_ID]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert_eq!(
        stderr_of(&output),
        "personal_project_locked: personal project settings are locked [field=defaultRepoId]\n"
    );
    drop(server);

    // Default-repository conflict renders repoId then field.
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => refusal_response(
            409,
            "conflict",
            marker,
            Some(json!({"repoId": REPO_ID, "field": "defaultRepoId"})),
        ),
        _ => unreachable!(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &token);
    let output = sandbox.run(&["repo", "remove", REPO_ID]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    let stderr = stderr_of(&output);
    assert_eq!(
        stderr,
        format!("conflict: command conflicted [repoId={REPO_ID} field=defaultRepoId]\n")
    );
    assert!(
        !stderr.contains(marker),
        "envelope message leaked: {stderr}"
    );
    assert!(!stderr.contains(&token), "token leaked: {stderr}");
    assert!(
        !stdout_of(&output).contains(&token),
        "token leaked on stdout"
    );
    drop(server);
}

/// Extract the `id:` value from one printed fact block.
fn block_id(block: &str) -> String {
    block
        .lines()
        .find_map(|line| line.strip_prefix("id: "))
        .expect("printed block carries an id")
        .to_string()
}

fn run_git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(cwd)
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
}

#[test]
fn repository_surface_against_real_hub_round_trips_lifecycle() {
    let sandbox = Sandbox::new();
    let hub = spawn_hub(&sandbox);

    let created = sandbox.run(&["project", "create", "ACME", "Acme Operations"]);
    let created_stdout = stdout_of(&created);
    assert_eq!(
        created.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&created)
    );
    let acme_id = block_id(&created_stdout);
    uuid::Uuid::parse_str(&acme_id).expect("project id is a UUID");

    let temp = tempfile::tempdir().expect("create local repo parent");
    let repo_path = temp.path().join("acme-app");
    fs::create_dir_all(&repo_path).expect("create local repo directory");
    run_git(&repo_path, &["init", "-q", "-b", "working"]);
    fs::write(repo_path.join("README.md"), "# acme-app\n").expect("write README");
    run_git(&repo_path, &["add", "README.md"]);
    run_git(
        &repo_path,
        &[
            "-c",
            "user.name=Tessik Test",
            "-c",
            "user.email=tessik-test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    );
    run_git(&repo_path, &["branch", "release"]);
    let local_path = repo_path.to_string_lossy().into_owned();

    // Add a local Repository with Hub defaults.
    let added = sandbox.run(&["repo", "add", &acme_id, "acme-app", &local_path]);
    let added_stdout = stdout_of(&added);
    assert_eq!(
        added.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&added)
    );
    assert!(
        added_stdout.starts_with("id: "),
        "added facts: {added_stdout}"
    );
    let repo_id = block_id(&added_stdout);
    uuid::Uuid::parse_str(&repo_id).expect("repository id is a UUID");
    assert!(
        added_stdout.contains(&format!("projectId: {acme_id}\n")),
        "added facts: {added_stdout}"
    );
    assert!(added_stdout.contains("name: acme-app\nkind: local\n"));
    assert!(added_stdout.contains(&format!("localPath: {local_path}\n")));
    assert!(added_stdout.contains("integrationBranch: working\nreleaseBranch: null\n"));
    assert!(added_stdout.contains("checks: []\ngithubRequiredChecks: []\nriskyPaths: []\n"));
    assert!(
        !added_stdout.contains(&hub.token) && !stderr_of(&added).contains(&hub.token),
        "CLI output leaked the Hub bootstrap token"
    );

    // List reports the Repository block and show matches add.
    let listed = sandbox.run(&["repo", "list"]);
    assert_eq!(
        listed.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&listed)
    );
    assert!(
        stdout_of(&listed).contains(&added_stdout),
        "list did not include repository block: {}",
        stdout_of(&listed)
    );
    let shown = sandbox.run(&["repo", "show", &repo_id]);
    assert_eq!(
        shown.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&shown)
    );
    assert_eq!(stdout_of(&shown), added_stdout);

    // Set the Project default Repository.
    let defaulted = sandbox.run(&["project", "set-default-repo", &acme_id, &repo_id]);
    assert_eq!(
        defaulted.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&defaulted)
    );
    assert!(
        stdout_of(&defaulted).contains(&format!("defaultRepoId: {repo_id}\n")),
        "defaulted facts: {}",
        stdout_of(&defaulted)
    );

    // Full replacement update with named release branch and policy lists.
    let update_options = r#"{"name":"acme-app-updated","integrationBranch":"working","releaseBranch":"release","checks":[{"name":"unit","command":"cargo test"}],"githubRequiredChecks":["CI / build"],"riskyPaths":["docs/**"]}"#;
    let updated = sandbox.run(&["repo", "update", &repo_id, update_options]);
    let updated_stdout = stdout_of(&updated);
    assert_eq!(
        updated.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&updated)
    );
    assert!(updated_stdout.contains("name: acme-app-updated\n"));
    assert!(updated_stdout.contains("integrationBranch: working\nreleaseBranch: release\n"));
    assert!(updated_stdout.contains(r#"checks: [{"name":"unit","command":"cargo test"}]"#));
    assert!(updated_stdout.contains(r#"githubRequiredChecks: ["CI / build"]"#));
    assert!(updated_stdout.contains(r#"riskyPaths: ["docs/**"]"#));

    // Missing branch refusal leaves the Repository unchanged and renders safe details.
    let missing_options = r#"{"name":"acme-app-updated","integrationBranch":"missing-branch","releaseBranch":null,"checks":[],"githubRequiredChecks":[],"riskyPaths":[]}"#;
    let missing = sandbox.run(&["repo", "update", &repo_id, missing_options]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(stdout_of(&missing).is_empty());
    assert_eq!(
        stderr_of(&missing),
        format!(
            "missing_branch: repository branch does not exist [repoId={repo_id} branch=missing-branch]\n"
        )
    );

    // Removing the Project default Repository is refused with safe details.
    let refused_remove = sandbox.run(&["repo", "remove", &repo_id]);
    assert_eq!(refused_remove.status.code(), Some(1));
    assert!(stdout_of(&refused_remove).is_empty());
    assert_eq!(
        stderr_of(&refused_remove),
        format!("conflict: command conflicted [repoId={repo_id} field=defaultRepoId]\n")
    );

    // Clear the default, then remove the Repository while preserving the local source.
    let cleared = sandbox.run(&["project", "set-default-repo", &acme_id]);
    assert_eq!(
        cleared.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&cleared)
    );
    assert!(stdout_of(&cleared).contains("defaultRepoId: null\n"));
    let removed = sandbox.run(&["repo", "remove", &repo_id]);
    assert_eq!(
        removed.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&removed)
    );
    assert!(stdout_of(&removed).starts_with(&format!("id: {repo_id}\n")));
    assert!(
        repo_path.is_dir(),
        "remove must not delete the local source directory"
    );
    assert!(
        repo_path.join("README.md").is_file(),
        "remove must not delete local source files"
    );
    assert!(
        repo_path.join(".git").is_dir(),
        "remove must not delete local git metadata"
    );
    drop(hub);
}
