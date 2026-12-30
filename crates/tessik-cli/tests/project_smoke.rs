//! Smoke tests for `tessik-cli project ...` flows.
//!
//! Fake-hub tests pin exact request sequences, command payloads, result
//! correlation, and typed refusal rendering. Real-hub tests drive a spawned
//! `tessik-hub` end to end. Output is deterministic and secret-free.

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

/// Canonical non-secret fact block printed for one Project.
fn project_block(key: &str, name: &str, kind: &str, autonomy: &str, id: &str) -> String {
    format!(
        "key: {key}\nname: {name}\nkind: {kind}\nautonomy: {autonomy}\nid: {id}\ndefaultRepoId: null\ncurvedBaseUrl: null\ncurvedProjectKey: null\n"
    )
}

fn personal_project_json(id: &str) -> Value {
    json!({
        "id": id,
        "key": "PERSONAL",
        "name": "Personal",
        "kind": "personal",
        "autonomy": "local_merge",
        "defaultRepoId": null,
        "createdAt": "2026-12-30T09:00:00.000Z",
        "updatedAt": "2026-12-30T09:00:00.000Z",
        "curvedBaseUrl": null,
        "curvedProjectKey": null
    })
}

fn acme_project_json(id: &str) -> Value {
    json!({
        "id": id,
        "key": "ACME",
        "name": "Acme Operations",
        "kind": "standard",
        "autonomy": "open_pr",
        "defaultRepoId": null,
        "createdAt": "2026-12-30T09:00:00.000Z",
        "updatedAt": "2026-12-30T09:00:00.000Z",
        "curvedBaseUrl": null,
        "curvedProjectKey": null
    })
}

const PERSONAL_ID: &str = "0190d8f0-0000-7000-8000-000000000001";
const ACME_ID: &str = "0190d8f0-0000-7000-8000-000000000003";

#[test]
fn project_list_against_fake_hub_prints_blocks_after_meta_gate() {
    let sandbox = Sandbox::new();
    let marker = format!("list_token_marker_{}", std::process::id());
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/projects" => http_json(
            200,
            &json!({
                "projects": [personal_project_json(PERSONAL_ID), acme_project_json(ACME_ID)]
            }),
        ),
        _ => http_json(
            404,
            &json!({"error": {"code": "not_found", "message": "not found", "retryable": false}}),
        ),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run(&["project", "list"]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        format!(
            "{}\n{}",
            project_block(
                "PERSONAL",
                "Personal",
                "personal",
                "local_merge",
                PERSONAL_ID
            ),
            project_block("ACME", "Acme Operations", "standard", "open_pr", ACME_ID)
        )
    );
    assert!(!stdout.contains(&marker), "stdout leaked token");
    assert!(!stderr.contains(&marker), "stderr leaked token");

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "expected meta then projects requests");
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
    assert_eq!(list.path, "/api/projects");
    assert_eq!(list.header("host"), Some(host.as_str()));
    assert!(list.header("origin").is_none(), "must not send Origin");
    assert_eq!(
        list.header("authorization"),
        Some(format!("Bearer {marker}").as_str())
    );
    assert_eq!(list.header_values("authorization").len(), 1);
    drop(server);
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
    project: Value,
) -> impl Fn(&RecordedRequest) -> Vec<u8> + Send + Sync + 'static {
    move |request: &RecordedRequest| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => {
            let body = request.json_body();
            let command_id = body["commandId"].as_str().expect("commandId").to_string();
            http_json(
                200,
                &command_response(&command_id, result_type, project.clone()),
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

#[test]
fn project_create_posts_exact_payload_and_prints_result_project() {
    let sandbox = Sandbox::new();
    let marker = format!("create_token_marker_{}", std::process::id());
    let server = FakeServer::start(commands_echoing(
        "project_created",
        acme_project_json(ACME_ID),
    ));
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run(&["project", "create", "ACME", "Acme Operations", "open_pr"]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        project_block("ACME", "Acme Operations", "standard", "open_pr", ACME_ID)
    );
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
                "type": "create_project",
                "content": {
                    "key": "ACME",
                    "name": "Acme Operations",
                    "autonomy": "open_pr"
                }
            }
        })
    );
    drop(server);
}

#[test]
fn project_create_without_autonomy_omits_the_field_and_uses_fresh_ids() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(commands_echoing(
        "project_created",
        acme_project_json(ACME_ID),
    ));
    write_hub_json_for(&sandbox, &server.base_url(), "create_ids_token");

    let first = sandbox.run(&["project", "create", "ACME", "Acme Operations"]);
    assert_eq!(
        first.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&first)
    );
    let second = sandbox.run(&["project", "create", "ACME", "Acme Operations"]);
    assert_eq!(
        second.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&second)
    );

    let requests = server.requests();
    let posts: Vec<&RecordedRequest> = requests
        .iter()
        .filter(|request| request.path == "/api/commands")
        .collect();
    assert_eq!(posts.len(), 2, "one POST per invocation");
    let first_body = posts[0].json_body();
    let second_body = posts[1].json_body();
    assert_eq!(
        first_body["command"],
        json!({
            "type": "create_project",
            "content": {"key": "ACME", "name": "Acme Operations"}
        }),
        "omitted autonomy must stay out of the payload"
    );
    assert_eq!(second_body["command"]["content"]["key"], "ACME");
    assert_ne!(
        first_body["commandId"], second_body["commandId"],
        "each invocation must use a fresh command id"
    );
    assert_uuid_v7(first_body["commandId"].as_str().expect("first id"));
    assert_uuid_v7(second_body["commandId"].as_str().expect("second id"));
    drop(server);
}

#[test]
fn project_show_fetches_the_project_by_id_after_meta_gate() {
    let sandbox = Sandbox::new();
    let marker = format!("show_token_marker_{}", std::process::id());
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        path if path == format!("/api/projects/{ACME_ID}") => {
            http_json(200, &acme_project_json(ACME_ID))
        }
        _ => http_json(
            404,
            &json!({"error": {"code": "not_found", "message": "not found", "retryable": false}}),
        ),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run(&["project", "show", ACME_ID]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        project_block("ACME", "Acme Operations", "standard", "open_pr", ACME_ID)
    );
    assert!(!stdout.contains(&marker), "stdout leaked token");

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "expected meta then project read");
    let host = format!("127.0.0.1:{}", server.port());
    let get = &requests[1];
    assert_eq!(get.method, "GET");
    assert_eq!(get.path, format!("/api/projects/{ACME_ID}"));
    assert_eq!(get.header("host"), Some(host.as_str()));
    assert!(get.header("origin").is_none(), "must not send Origin");
    assert_eq!(
        get.header("authorization"),
        Some(format!("Bearer {marker}").as_str())
    );
    drop(server);
}

#[test]
fn project_show_rejects_malformed_ids_as_usage_errors_without_requests() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(|_| {
        http_json(
            500,
            &json!({"error": {"code": "internal", "message": "unused", "retryable": false}}),
        )
    });
    write_hub_json_for(&sandbox, &server.base_url(), "show_usage_token");

    for bad in [
        "not-a-uuid",
        "",
        "../escape",
        "0190d8f0-0000-7000-8000-00000000000",
        "0190d8f0-0000-7000-8000-000000000000extra",
    ] {
        let output = sandbox.run(&["project", "show", bad]);
        assert_eq!(
            output.status.code(),
            Some(1),
            "bad id {bad:?} must exit nonzero"
        );
        assert!(stdout_of(&output).is_empty(), "bad id {bad:?} wrote stdout");
        assert!(
            stderr_of(&output).starts_with("invalid_usage: "),
            "bad id {bad:?}: {}",
            stderr_of(&output)
        );
    }
    assert!(
        server.requests().is_empty(),
        "usage errors must not touch the Hub"
    );
    drop(server);
}

fn updated_acme_json(id: &str, name: &str, autonomy: &str) -> Value {
    json!({
        "id": id,
        "key": "ACME",
        "name": name,
        "kind": "standard",
        "autonomy": autonomy,
        "defaultRepoId": null,
        "createdAt": "2026-12-30T09:00:00.000Z",
        "updatedAt": "2026-12-30T10:00:00.000Z",
        "curvedBaseUrl": null,
        "curvedProjectKey": null
    })
}

fn bound_beta_json(id: &str) -> Value {
    json!({
        "id": id,
        "key": "BETA",
        "name": "Beta Labs",
        "kind": "standard",
        "autonomy": "local_merge",
        "defaultRepoId": null,
        "createdAt": "2026-12-30T09:00:00.000Z",
        "updatedAt": "2026-12-30T10:00:00.000Z",
        "curvedBaseUrl": "https://tracker.example.com",
        "curvedProjectKey": "TES"
    })
}

const BETA_ID: &str = "0190d8f0-0000-7000-8000-000000000006";

#[test]
fn project_update_posts_exact_payload_and_prints_result_project() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(commands_echoing(
        "project_updated",
        updated_acme_json(ACME_ID, "Acme Refined", "ask"),
    ));
    write_hub_json_for(&sandbox, &server.base_url(), "update_token");

    // Uppercase identifier input normalizes to the canonical lowercase form.
    let upper_id = ACME_ID.to_ascii_uppercase();
    let output = sandbox.run(&["project", "update", &upper_id, "Acme Refined", "ask"]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        project_block("ACME", "Acme Refined", "standard", "ask", ACME_ID)
    );

    let posts: Vec<RecordedRequest> = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/commands")
        .collect();
    assert_eq!(posts.len(), 1, "one POST per invocation");
    let body = posts[0].json_body();
    assert_uuid_v7(body["commandId"].as_str().expect("commandId"));
    assert_eq!(
        body["command"],
        json!({
            "type": "update_project",
            "content": {
                "projectId": ACME_ID,
                "name": "Acme Refined",
                "autonomy": "ask"
            }
        })
    );
    drop(server);
}

#[test]
fn project_update_without_autonomy_omits_the_field() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(commands_echoing(
        "project_updated",
        updated_acme_json(ACME_ID, "Renamed Only", "open_pr"),
    ));
    write_hub_json_for(&sandbox, &server.base_url(), "update_name_token");

    let output = sandbox.run(&["project", "update", ACME_ID, "Renamed Only"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    assert_eq!(
        stdout_of(&output),
        project_block("ACME", "Renamed Only", "standard", "open_pr", ACME_ID)
    );

    let posts: Vec<RecordedRequest> = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/commands")
        .collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posts[0].json_body()["command"],
        json!({
            "type": "update_project",
            "content": {"projectId": ACME_ID, "name": "Renamed Only"}
        }),
        "omitted autonomy must stay out of the payload"
    );
    drop(server);
}

#[test]
fn project_set_curved_binding_posts_exact_payload() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(commands_echoing(
        "project_curved_binding_changed",
        bound_beta_json(BETA_ID),
    ));
    write_hub_json_for(&sandbox, &server.base_url(), "bind_token");

    let output = sandbox.run(&[
        "project",
        "set-curved-binding",
        BETA_ID,
        "https://tracker.example.com",
        "TES",
    ]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        format!(
            "key: BETA\nname: Beta Labs\nkind: standard\nautonomy: local_merge\nid: {BETA_ID}\ndefaultRepoId: null\ncurvedBaseUrl: https://tracker.example.com\ncurvedProjectKey: TES\n"
        )
    );

    let posts: Vec<RecordedRequest> = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/commands")
        .collect();
    assert_eq!(posts.len(), 1);
    let body = posts[0].json_body();
    assert_uuid_v7(body["commandId"].as_str().expect("commandId"));
    assert_eq!(
        body["command"],
        json!({
            "type": "set_project_curved_binding",
            "content": {
                "projectId": BETA_ID,
                "curvedBaseUrl": "https://tracker.example.com",
                "curvedProjectKey": "TES"
            }
        })
    );
    drop(server);
}

#[test]
fn project_clear_curved_binding_posts_project_id_only() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(commands_echoing(
        "project_curved_binding_changed",
        acme_project_json(ACME_ID),
    ));
    write_hub_json_for(&sandbox, &server.base_url(), "clear_bind_token");

    let output = sandbox.run(&["project", "clear-curved-binding", ACME_ID]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    assert_eq!(
        stdout_of(&output),
        project_block("ACME", "Acme Operations", "standard", "open_pr", ACME_ID)
    );

    let posts: Vec<RecordedRequest> = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/api/commands")
        .collect();
    assert_eq!(posts.len(), 1);
    let body = posts[0].json_body();
    assert_uuid_v7(body["commandId"].as_str().expect("commandId"));
    assert_eq!(
        body["command"],
        json!({
            "type": "clear_project_curved_binding",
            "content": {"projectId": ACME_ID}
        })
    );
    drop(server);
}

#[test]
fn project_write_commands_reject_malformed_ids_without_requests() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(|_| {
        http_json(
            500,
            &json!({"error": {"code": "internal", "message": "unused", "retryable": false}}),
        )
    });
    write_hub_json_for(&sandbox, &server.base_url(), "write_usage_token");

    let cases: [&[&str]; 4] = [
        &["project", "update", "bad-id", "Name"],
        &["project", "update", "bad-id", "Name", "ask"],
        &[
            "project",
            "set-curved-binding",
            "bad-id",
            "https://tracker.example.com",
            "TES",
        ],
        &["project", "clear-curved-binding", "bad-id"],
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

#[test]
fn project_refusals_print_stable_codes_with_safe_details_and_no_secrets() {
    let sandbox = Sandbox::new();
    let marker = "REFUSAL_BODY_SECRET_MARKER";

    // Reserved PERSONAL key: invalid_command with the safe field token.
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => refusal_response(
            400,
            "invalid_command",
            marker,
            Some(json!({"field": "key"})),
        ),
        _ => unreachable!(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), "refusal_token_1");
    let output = sandbox.run(&["project", "create", "PERSONAL", "Personal"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stdout_of(&output).is_empty(),
        "refusals must not write stdout"
    );
    assert_eq!(
        stderr_of(&output),
        "invalid_command: command was refused [field=key]\n"
    );
    drop(server);

    // Personal lock on autonomy: typed code plus the locked setting.
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => refusal_response(
            409,
            "personal_project_locked",
            marker,
            Some(json!({"field": "autonomy"})),
        ),
        _ => unreachable!(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), "refusal_token_2");
    let output = sandbox.run(&["project", "update", PERSONAL_ID, "Renamed", "ask"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr_of(&output),
        "personal_project_locked: personal project settings are locked [field=autonomy]\n"
    );
    drop(server);

    // Curved binding on the personal Project refuses with its own token.
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => refusal_response(
            409,
            "personal_project_locked",
            marker,
            Some(json!({"field": "curvedBinding"})),
        ),
        _ => unreachable!(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), "refusal_token_3");
    let output = sandbox.run(&[
        "project",
        "set-curved-binding",
        PERSONAL_ID,
        "https://tracker.example.com",
        "TES",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr_of(&output),
        "personal_project_locked: personal project settings are locked [field=curvedBinding]\n"
    );
    drop(server);

    // Unknown Project read: not_found mapping; bare 404 without an envelope
    // also classifies by status.
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        path if path == format!("/api/projects/{ACME_ID}") => refusal_response(
            404,
            "not_found",
            marker,
            Some(json!({"field": "projectId"})),
        ),
        path if path == format!("/api/projects/{BETA_ID}") => {
            http_bytes(404, "text/plain", b"plain not found")
        }
        _ => unreachable!(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), "refusal_token_4");
    let output = sandbox.run(&["project", "show", ACME_ID]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr_of(&output),
        "not_found: resource was not found [field=projectId]\n"
    );
    let output = sandbox.run(&["project", "show", BETA_ID]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stderr_of(&output), "not_found: resource was not found\n");
    drop(server);

    // Conflict renders every safe detail slot in a fixed order.
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => refusal_response(
            409,
            "conflict",
            marker,
            Some(json!({
                "repoId": "0190d8f0-0000-7000-8000-000000000009",
                "branch": "working",
                "path": "docs/plan.md",
                "field": "name"
            })),
        ),
        _ => unreachable!(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), "refusal_token_5");
    let output = sandbox.run(&["project", "update", ACME_ID, "Clash"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr_of(&output),
        "conflict: command conflicted [repoId=0190d8f0-0000-7000-8000-000000000009 branch=working path=docs/plan.md field=name]\n"
    );
    drop(server);

    // Refusals without details keep the plain static form.
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => refusal_response(400, "invalid_command", marker, None),
        _ => unreachable!(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), "refusal_token_6");
    let output = sandbox.run(&["project", "create", "acme", "Name"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stderr_of(&output), "invalid_command: command was refused\n");
    drop(server);
}

#[test]
fn refusal_output_never_echoes_envelope_messages_or_tokens() {
    let sandbox = Sandbox::new();
    let marker = "ENVELOPE_LEAK_CHECK_MARKER";
    let token = format!("leak_token_{marker}");
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => refusal_response(
            400,
            "invalid_command",
            marker,
            Some(json!({"field": "autonomy"})),
        ),
        _ => unreachable!(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &token);
    let output = sandbox.run(&["project", "create", "ACME", "Name", "hyper_mode"]);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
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

#[test]
fn usage_lists_project_commands() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(|_| meta_ok());
    write_hub_json_for(&sandbox, &server.base_url(), "usage_list_token");
    let output = sandbox.run(&["projects"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr_of(&output);
    assert!(
        stderr.starts_with("invalid_usage: usage: tessik-cli status |"),
        "usage prefix: {stderr}"
    );
    for segment in [
        "project list",
        "project create <key> <name> [<autonomy>]",
        "project show <project_id>",
        "project update <project_id> <name> [<autonomy>]",
        "project set-curved-binding <project_id> <curved_base_url> <curved_project_key>",
        "project clear-curved-binding <project_id>",
        "project set-default-repo <project_id> [<repo_id>]",
        "repo list",
        "repo add <project_id> <name> <local_path> [<options_json>]",
        "repo show <repo_id>",
        "repo update <repo_id> <options_json>",
        "repo remove <repo_id>",
    ] {
        assert!(
            stderr.contains(segment),
            "usage missing {segment:?}: {stderr}"
        );
    }
    drop(server);
}

/// Extract the `id:` value from one printed Project block.
fn block_id(block: &str) -> String {
    block
        .lines()
        .find_map(|line| line.strip_prefix("id: "))
        .expect("project block carries an id")
        .to_string()
}

/// Count printed Project blocks by their `key:` lines.
fn block_keys(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("key: "))
        .map(str::to_string)
        .collect()
}

#[test]
fn project_surface_against_real_hub_seeds_personal_and_round_trips_setup() {
    let sandbox = Sandbox::new();
    let hub = spawn_hub(&sandbox);

    // Fresh Hub seeds exactly one locked Personal Project.
    let list = sandbox.run(&["project", "list"]);
    let list_stdout = stdout_of(&list);
    assert_eq!(list.status.code(), Some(0), "stderr: {}", stderr_of(&list));
    assert_eq!(block_keys(&list_stdout), vec!["PERSONAL".to_string()]);
    assert!(
        list_stdout.contains("name: Personal\nkind: personal\nautonomy: local_merge\n"),
        "personal facts: {list_stdout}"
    );
    assert!(list_stdout.contains("defaultRepoId: null\n"));
    assert!(list_stdout.contains("curvedBaseUrl: null\ncurvedProjectKey: null\n"));
    let personal_id = block_id(&list_stdout);
    uuid::Uuid::parse_str(&personal_id).expect("personal id is a UUID");
    assert!(
        !list_stdout.contains(&hub.token) && !stderr_of(&list).contains(&hub.token),
        "CLI output leaked the Hub bootstrap token"
    );

    // Standard Project create with explicit autonomy.
    let created = sandbox.run(&["project", "create", "ACME", "Acme Operations", "open_pr"]);
    let created_stdout = stdout_of(&created);
    assert_eq!(
        created.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&created)
    );
    assert!(
        created_stdout
            .starts_with("key: ACME\nname: Acme Operations\nkind: standard\nautonomy: open_pr\n"),
        "created facts: {created_stdout}"
    );
    let acme_id = block_id(&created_stdout);

    // Create without autonomy defaults to open_pr per ADR 0012.
    let created_default = sandbox.run(&["project", "create", "BETA", "Beta Labs"]);
    assert_eq!(
        created_default.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&created_default)
    );
    assert!(
        stdout_of(&created_default).contains("autonomy: open_pr\n"),
        "default autonomy: {}",
        stdout_of(&created_default)
    );

    // List reflects every Project exactly once.
    let list = sandbox.run(&["project", "list"]);
    assert_eq!(list.status.code(), Some(0));
    let mut keys = block_keys(&stdout_of(&list));
    keys.sort();
    assert_eq!(keys, vec!["ACME", "BETA", "PERSONAL"]);

    // Show returns the same facts as create for one Project.
    let shown = sandbox.run(&["project", "show", &acme_id]);
    assert_eq!(
        shown.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&shown)
    );
    assert_eq!(stdout_of(&shown), created_stdout);

    // Update renames and re-levels autonomy.
    let updated = sandbox.run(&["project", "update", &acme_id, "Renamed Acme", "local_merge"]);
    assert_eq!(
        updated.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&updated)
    );
    assert!(
        stdout_of(&updated)
            .starts_with("key: ACME\nname: Renamed Acme\nkind: standard\nautonomy: local_merge\n"),
        "updated facts: {}",
        stdout_of(&updated)
    );

    // Curved binding round trip on a standard Project, then idempotent clear.
    let bound = sandbox.run(&[
        "project",
        "set-curved-binding",
        &acme_id,
        "https://tracker.example.com",
        "TES",
    ]);
    assert_eq!(
        bound.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&bound)
    );
    assert!(
        stdout_of(&bound)
            .contains("curvedBaseUrl: https://tracker.example.com\ncurvedProjectKey: TES\n"),
        "bound facts: {}",
        stdout_of(&bound)
    );
    let cleared = sandbox.run(&["project", "clear-curved-binding", &acme_id]);
    assert_eq!(
        cleared.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&cleared)
    );
    assert!(
        stdout_of(&cleared).contains("curvedBaseUrl: null\ncurvedProjectKey: null\n"),
        "cleared facts: {}",
        stdout_of(&cleared)
    );
    let cleared_again = sandbox.run(&["project", "clear-curved-binding", &acme_id]);
    assert_eq!(
        cleared_again.status.code(),
        Some(0),
        "idempotent clear refused: {}",
        stderr_of(&cleared_again)
    );

    // Refusals exit nonzero with the stable typed code and safe details.
    let reserved = sandbox.run(&["project", "create", "PERSONAL", "Dup personal"]);
    assert_eq!(reserved.status.code(), Some(1));
    assert!(stdout_of(&reserved).is_empty());
    assert!(
        stderr_of(&reserved).starts_with("invalid_command: command was refused [field=key]"),
        "reserved key refusal: {}",
        stderr_of(&reserved)
    );

    let bad_key = sandbox.run(&["project", "create", "acme", "Lowercase"]);
    assert_eq!(bad_key.status.code(), Some(1));
    assert!(
        stderr_of(&bad_key).starts_with("invalid_command: command was refused [field=key]"),
        "grammar refusal: {}",
        stderr_of(&bad_key)
    );

    let locked_autonomy = sandbox.run(&["project", "update", &personal_id, "Locked", "ask"]);
    assert_eq!(locked_autonomy.status.code(), Some(1));
    assert!(
        stderr_of(&locked_autonomy).starts_with(
            "personal_project_locked: personal project settings are locked [field=autonomy]"
        ),
        "lock refusal: {}",
        stderr_of(&locked_autonomy)
    );

    let locked_binding = sandbox.run(&[
        "project",
        "set-curved-binding",
        &personal_id,
        "https://tracker.example.com",
        "TES",
    ]);
    assert_eq!(locked_binding.status.code(), Some(1));
    assert!(
        stderr_of(&locked_binding).starts_with(
            "personal_project_locked: personal project settings are locked [field=curvedBinding]"
        ),
        "binding lock refusal: {}",
        stderr_of(&locked_binding)
    );

    let insecure = sandbox.run(&[
        "project",
        "set-curved-binding",
        &acme_id,
        "http://tracker.example.com",
        "TES",
    ]);
    assert_eq!(insecure.status.code(), Some(1));
    assert!(
        stderr_of(&insecure)
            .starts_with("invalid_command: command was refused [field=curvedBaseUrl]"),
        "https-only refusal: {}",
        stderr_of(&insecure)
    );

    let unknown = sandbox.run(&["project", "show", "0190d8f0-0000-7000-8000-0000000000ff"]);
    assert_eq!(unknown.status.code(), Some(1));
    assert_eq!(stderr_of(&unknown), "not_found: resource was not found\n");

    // Restart keeps the seed unique: no duplicated PERSONAL row.
    drop(hub);
    fs::remove_file(sandbox.home().join("hub.json")).expect("remove stale hub.json");
    let hub = spawn_hub(&sandbox);
    let restarted = sandbox.run(&["project", "list"]);
    assert_eq!(restarted.status.code(), Some(0));
    let mut keys = block_keys(&stdout_of(&restarted));
    keys.sort();
    assert_eq!(keys, vec!["ACME", "BETA", "PERSONAL"]);
    assert_eq!(
        keys.iter().filter(|key| key.as_str() == "PERSONAL").count(),
        1,
        "restart duplicated the personal Project: {keys:?}"
    );
    drop(hub);
}
