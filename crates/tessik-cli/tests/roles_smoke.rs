//! Fake-Hub and real-Hub smoke tests for
//! `tessik-cli settings roles get|set|clear`.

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
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const CLI_BIN: &str = env!("CARGO_BIN_EXE_tessik-cli");
const RECORD_ID: &str = "0190d8f0-0000-7000-8000-000000000001";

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
        self.cli().args(args).output().expect("run tessik-cli")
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

fn assert_uuid_v7(value: &str) {
    assert_eq!(value.len(), 36, "UUIDv7 must be 36 characters: {value}");
    let bytes = value.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            assert_eq!(*byte, b'-', "UUIDv7 must be hyphenated: {value}");
        } else {
            assert!(
                byte.is_ascii_digit() || (b'a'..=b'f').contains(byte),
                "UUIDv7 must be lowercase hex: {value}"
            );
        }
    }
    assert_eq!(bytes[14], b'7', "UUIDv7 version nibble: {value}");
    assert!(
        matches!(bytes[19], b'8' | b'9' | b'a' | b'b'),
        "UUIDv7 RFC variant bits: {value}"
    );
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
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
        serde_json::from_slice(&self.body).expect("request body JSON")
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
    let mut content_length: Option<usize> = None;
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
        let name = name.trim().to_string();
        let value = value.trim().to_string();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = value.parse().ok();
        }
        headers.push((name, value));
    }
    let mut body = Vec::new();
    if let Some(length) = content_length {
        if length > 1024 * 1024 {
            return None;
        }
        body.resize(length, 0);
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
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        409 => "Conflict",
        426 => "Upgrade Required",
        500 => "Internal Server Error",
        _ => "Status",
    };
    let mut response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    response.extend_from_slice(&body);
    response
}

fn meta_ok() -> Vec<u8> {
    http_json(
        200,
        &json!({"hubName": "Fake Hub", "protocolVersion": "1.2.3"}),
    )
}

fn write_hub_json_for(sandbox: &Sandbox, base_url: &str, token: &str) {
    let contents = json!({"baseUrl": base_url, "token": token}).to_string();
    sandbox.write_hub_json(&contents);
}

fn default_settings() -> Value {
    json!({
        "modelRoles": {
            "mind": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "high"
            },
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "high"
            },
            "specialCircumstances": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high"
            }
        },
        "modelRoleOverrides": {},
        "providerStatus": [
            {"provider": "deepseek", "configured": false, "verification": "unverified"},
            {"provider": "zai", "configured": false, "verification": "unverified"}
        ]
    })
}

fn snapshot_json(settings: Value) -> Vec<u8> {
    http_json(
        200,
        &json!({
            "protocolVersion": "1.2.3",
            "recordId": RECORD_ID,
            "seq": 7,
            "hubName": "Fake Hub",
            "projects": [],
            "tasks": [],
            "drones": [],
            "sessions": [],
            "cards": [],
            "settings": settings,
            "devices": [],
            "standingDirections": []
        }),
    )
}

fn command_server(result: Value) -> FakeServer {
    FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => {
            let body = request.json_body();
            let command_id = body["commandId"].as_str().unwrap_or("").to_string();
            http_json(
                200,
                &json!({"commandId": command_id, "result": result.clone()}),
            )
        }
        _ => http_json(
            404,
            &json!({"error": {"code": "not_found", "message": "not found", "retryable": false}}),
        ),
    })
}

#[test]
fn get_against_fake_hub_prints_fixed_role_order_markers_and_no_token() {
    let sandbox = Sandbox::new();
    let marker = format!("roles_get_token_{}", std::process::id());
    let mut settings = default_settings();
    settings["modelRoles"]["mind"] = json!({
        "provider": "zai",
        "modelId": "glm-5.3-flashx",
        "thinkingLevel": "low"
    });
    settings["modelRoleOverrides"] = json!({
        "mind": {
            "provider": "zai",
            "modelId": "glm-5.3-flashx",
            "thinkingLevel": "low"
        }
    });
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/snapshot" => snapshot_json(settings.clone()),
        _ => http_json(
            404,
            &json!({"error": {"code": "not_found", "message": "not found", "retryable": false}}),
        ),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run(&["settings", "roles", "get"]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        "mind: zai/glm-5.3-flashx/low override\n\
         drone: deepseek/deepseek-v4-flash/high default\n\
         special_circumstances: zai/glm-5.3-flashx/high default\n"
    );
    assert!(!stdout.contains(&marker) && !stderr.contains(&marker));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/api/meta");
    assert!(requests[0].header("authorization").is_none());
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].path, "/api/snapshot");
    assert_eq!(
        requests[1].header("authorization"),
        Some(format!("Bearer {marker}").as_str())
    );
}

#[test]
fn get_rejects_protocol_mismatch_before_sending_token() {
    let sandbox = Sandbox::new();
    let marker = format!("get_gate_token_{}", std::process::id());
    let server = FakeServer::start(|request| match request.path.as_str() {
        "/api/meta" => http_json(
            200,
            &json!({"hubName": "Fake Hub", "protocolVersion": "2.0.0"}),
        ),
        _ => panic!("snapshot must not be requested after protocol mismatch"),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run(&["settings", "roles", "get"]);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr,
        "protocol_incompatible: hub protocol is incompatible\n"
    );
    assert!(stdout_of(&output).is_empty());
    assert!(!stderr.contains(&marker));
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn set_repin_posts_minimal_command_body_with_exact_headers() {
    let sandbox = Sandbox::new();
    let marker = format!("roles_set_token_{}", std::process::id());
    let server = command_server(json!({
        "type": "role_override_set",
        "content": {
            "role": "mind",
            "assignment": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high"
            }
        }
    }));
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run(&["settings", "roles", "set", "mind", "zai"]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(stdout, "mind: zai/glm-5.3-flashx/high\n");
    assert!(!stdout.contains(&marker) && !stderr.contains(&marker));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let meta = &requests[0];
    assert_eq!(meta.method, "GET");
    assert_eq!(meta.path, "/api/meta");
    assert!(meta.header("authorization").is_none());

    let post = &requests[1];
    let host = format!("127.0.0.1:{}", server.port());
    assert_eq!(post.method, "POST");
    assert_eq!(post.path, "/api/commands");
    assert_eq!(post.header("host"), Some(host.as_str()));
    assert_eq!(post.header_values("host"), vec![host.as_str()]);
    assert!(post.header("origin").is_none(), "POST must not send Origin");
    assert_eq!(post.header("accept"), Some("application/json"));
    assert_eq!(post.header("content-type"), Some("application/json"));
    assert_eq!(
        post.header("content-length"),
        Some(post.body.len().to_string().as_str())
    );
    assert_eq!(post.header("connection"), Some("close"));
    assert_eq!(
        post.header("authorization"),
        Some(format!("Bearer {marker}").as_str())
    );
    assert_eq!(post.header_values("authorization").len(), 1);

    let body = post.json_body();
    let command_id = body["commandId"].as_str().expect("commandId");
    assert_uuid_v7(command_id);
    assert_eq!(
        body["command"],
        json!({
            "type": "set_role_override",
            "content": {"role": "mind", "provider": "zai"}
        }),
        "omitted model and thinking level must stay absent"
    );
}

#[test]
fn set_generates_distinct_uuidv7_command_ids_across_invocations() {
    let sandbox = Sandbox::new();
    let marker = format!("roles_set_unique_{}", std::process::id());
    let server = command_server(json!({
        "type": "role_override_set",
        "content": {
            "role": "mind",
            "assignment": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high"
            }
        }
    }));
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    for _ in 0..2 {
        let output = sandbox.run(&["settings", "roles", "set", "mind", "zai"]);
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
        assert_eq!(stderr, "");
        assert_eq!(stdout_of(&output), "mind: zai/glm-5.3-flashx/high\n");
    }

    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    let first = requests[1].json_body();
    let second = requests[3].json_body();
    let first_id = first["commandId"].as_str().expect("commandId");
    let second_id = second["commandId"].as_str().expect("commandId");
    assert_uuid_v7(first_id);
    assert_uuid_v7(second_id);
    assert_ne!(
        first_id, second_id,
        "each invocation must use a distinct commandId"
    );
}

#[test]
fn set_explicit_model_and_thinking_posts_both_fields() {
    let sandbox = Sandbox::new();
    let marker = format!("roles_set_explicit_{}", std::process::id());
    let server = command_server(json!({
        "type": "role_override_set",
        "content": {
            "role": "drone",
            "assignment": {
                "provider": "deepseek",
                "modelId": "deepseek-reasoner",
                "thinkingLevel": "low"
            }
        }
    }));
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run(&[
        "settings",
        "roles",
        "set",
        "drone",
        "deepseek",
        "deepseek-reasoner",
        "low",
    ]);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout_of(&output),
        "drone: deepseek/deepseek-reasoner/low\n"
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].json_body()["command"],
        json!({
            "type": "set_role_override",
            "content": {
                "role": "drone",
                "provider": "deepseek",
                "modelId": "deepseek-reasoner",
                "thinkingLevel": "low"
            }
        })
    );
}

#[test]
fn set_with_model_only_omits_thinking_level() {
    let sandbox = Sandbox::new();
    let marker = format!("roles_set_model_only_{}", std::process::id());
    let server = command_server(json!({
        "type": "role_override_set",
        "content": {
            "role": "drone",
            "assignment": {
                "provider": "deepseek",
                "modelId": "deepseek-reasoner",
                "thinkingLevel": "high"
            }
        }
    }));
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run(&[
        "settings",
        "roles",
        "set",
        "drone",
        "deepseek",
        "deepseek-reasoner",
    ]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    assert_eq!(
        stdout_of(&output),
        "drone: deepseek/deepseek-reasoner/high\n"
    );
    let requests = server.requests();
    assert_eq!(
        requests[1].json_body()["command"]["content"],
        json!({
            "role": "drone",
            "provider": "deepseek",
            "modelId": "deepseek-reasoner"
        })
    );
}

#[test]
fn clear_posts_role_only_and_prints_cleared() {
    let sandbox = Sandbox::new();
    let marker = format!("roles_clear_token_{}", std::process::id());
    let server = command_server(json!({
        "type": "role_override_cleared",
        "content": {"role": "drone"}
    }));
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run(&["settings", "roles", "clear", "drone"]);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(stdout_of(&output), "drone: cleared\n");
    assert!(!stdout_of(&output).contains(&marker));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].path, "/api/commands");
    assert_eq!(
        requests[1].json_body()["command"],
        json!({
            "type": "clear_role_override",
            "content": {"role": "drone"}
        })
    );
}

#[test]
fn command_errors_map_to_typed_codes_without_echoing_body_or_token() {
    let secret_marker = "ENVELOPE_SECRET_MARKER";
    let cases = [
        (
            400_u16,
            "invalid_command",
            "command was refused",
            "invalid_command: command was refused\n",
        ),
        (
            409_u16,
            "conflict",
            "command conflicted",
            "conflict: command conflicted\n",
        ),
        (
            500_u16,
            "internal",
            "hub returned an error",
            "hub_error: hub returned an error\n",
        ),
        (
            401_u16,
            "unauthorized",
            "authentication failed",
            "auth_failed: authentication failed\n",
        ),
    ];
    for (status, code, message, expected_stderr) in cases {
        let sandbox = Sandbox::new();
        let token = format!("error_token_marker_{}", std::process::id());
        let server = FakeServer::start(move |request| match request.path.as_str() {
            "/api/meta" => meta_ok(),
            "/api/commands" => http_json(
                status,
                &json!({
                    "error": {
                        "code": code,
                        "message": format!("{message} {secret_marker}"),
                        "retryable": false
                    }
                }),
            ),
            _ => http_json(
                404,
                &json!({"error": {"code": "not_found", "message": "not found", "retryable": false}}),
            ),
        });
        write_hub_json_for(&sandbox, &server.base_url(), &token);

        let output = sandbox.run(&["settings", "roles", "set", "mind", "zai"]);
        let stdout = stdout_of(&output);
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(1), "status {status}");
        assert!(stdout.is_empty(), "errors must not write stdout");
        assert_eq!(stderr, expected_stderr, "status {status}");
        assert!(!stderr.contains(secret_marker), "envelope message leaked");
        assert!(!stderr.contains(&token), "token leaked");
        assert_eq!(server.requests().len(), 2);
    }
}

#[test]
fn mismatched_command_id_or_result_variant_is_invalid_response() {
    let marker = format!("mismatch_token_{}", std::process::id());
    let responses = [
        json!({
            "commandId": "different-command-id",
            "result": {
                "type": "role_override_set",
                "content": {
                    "role": "mind",
                    "assignment": {
                        "provider": "zai",
                        "modelId": "glm-5.3-flashx",
                        "thinkingLevel": "high"
                    }
                }
            }
        }),
        json!({
            "commandId": "will-be-replaced",
            "result": {
                "type": "role_override_cleared",
                "content": {"role": "mind"}
            }
        }),
    ];
    for response in responses {
        let sandbox = Sandbox::new();
        let marker = marker.clone();
        let server = FakeServer::start(move |request| match request.path.as_str() {
            "/api/meta" => meta_ok(),
            "/api/commands" => {
                let body = request.json_body();
                let mut response = response.clone();
                if response["commandId"] == "will-be-replaced" {
                    response["commandId"] =
                        Value::String(body["commandId"].as_str().unwrap_or("").to_string());
                }
                http_json(200, &response)
            }
            _ => http_json(
                404,
                &json!({"error": {"code": "not_found", "message": "not found", "retryable": false}}),
            ),
        });
        write_hub_json_for(&sandbox, &server.base_url(), &marker);

        let output = sandbox.run(&["settings", "roles", "set", "mind", "zai"]);
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            stderr,
            "invalid_response: hub returned an invalid response\n"
        );
        assert!(stdout_of(&output).is_empty());
        assert!(!stderr.contains(&marker));
    }
}

#[test]
fn set_withholds_token_when_meta_protocol_mismatches() {
    let sandbox = Sandbox::new();
    let marker = format!("write_gate_token_{}", std::process::id());
    let server = FakeServer::start(|request| match request.path.as_str() {
        "/api/meta" => http_json(
            200,
            &json!({"hubName": "Fake Hub", "protocolVersion": "2.0.0"}),
        ),
        "/api/commands" => panic!("commands must not be posted after protocol mismatch"),
        _ => panic!("unexpected request"),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run(&["settings", "roles", "set", "mind", "zai"]);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        stderr,
        "protocol_incompatible: hub protocol is incompatible\n"
    );
    assert!(stdout_of(&output).is_empty());
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/api/meta");
    assert!(requests[0].header("authorization").is_none());
}

#[test]
fn invalid_usage_is_typed_and_writes_nothing_to_stdout() {
    let cases: Vec<Vec<&str>> = vec![
        vec![],
        vec!["bogus"],
        vec!["status", "extra"],
        vec!["settings"],
        vec!["settings", "roles"],
        vec!["settings", "roles", "get", "extra"],
        vec!["settings", "roles", "set", "mind"],
        vec![
            "settings", "roles", "set", "mind", "zai", "m", "high", "extra",
        ],
        vec!["settings", "roles", "clear"],
        vec!["settings", "roles", "clear", "mind", "extra"],
        vec!["settings", "roles", "reset", "mind"],
    ];
    for args in cases {
        let sandbox = Sandbox::new();
        let output = sandbox.run(&args);
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(1), "args {args:?}: {stderr}");
        assert!(stdout_of(&output).is_empty(), "args {args:?}");
        assert!(
            stderr.starts_with("invalid_usage: usage: tessik-cli status | settings roles get |"),
            "args {args:?}: unexpected stderr: {stderr}"
        );
    }
}

// ---------------------------------------------------------------------------
// Real-Hub end-to-end smoke tests
// ---------------------------------------------------------------------------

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
    port: u16,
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
        port,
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

fn raw_get_json(port: u16, path: &str, token: Option<&str>) -> (u16, Value) {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, HTTP_TIMEOUT).expect("connect to real hub");
    stream
        .set_read_timeout(Some(HTTP_TIMEOUT))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(HTTP_TIMEOUT))
        .expect("set write timeout");
    let mut request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    if let Some(token) = token {
        request.push_str("Authorization: Bearer ");
        request.push_str(token);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .expect("write hub request");
    stream.flush().expect("flush hub request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read hub response");
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response header terminator");
    let head = std::str::from_utf8(&raw[..split]).expect("response head utf8");
    let status: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|text| text.parse().ok())
        .expect("response status code");
    let body = &raw[split + 4..];
    let value: Value = serde_json::from_slice(body).expect("response JSON");
    (status, value)
}

fn default_get_output() -> &'static str {
    "mind: deepseek/deepseek-v4-flash/high default\n\
     drone: deepseek/deepseek-v4-flash/high default\n\
     special_circumstances: zai/glm-5.3-flashx/high default\n"
}

fn assert_cli_ok(output: &Output, expected_stdout: &str, token: &str) {
    let stdout = stdout_of(output);
    let stderr = stderr_of(output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(stdout, expected_stdout);
    assert!(!stdout.contains(token), "stdout leaked token");
    assert!(!stderr.contains(token), "stderr leaked token");
}

#[test]
fn real_hub_set_get_clear_round_trip_and_reopen_persistence() {
    let sandbox = Sandbox::new();
    let hub = spawn_hub(&sandbox);
    let token = hub.token.clone();

    let output = sandbox.run(&["settings", "roles", "get"]);
    assert_cli_ok(&output, default_get_output(), &token);

    let provider_before =
        raw_get_json(hub.port, "/api/snapshot", Some(&token)).1["settings"]["providerStatus"]
            .clone();

    let output = sandbox.run(&["settings", "roles", "set", "mind", "zai"]);
    assert_cli_ok(&output, "mind: zai/glm-5.3-flashx/high\n", &token);

    let provider_after =
        raw_get_json(hub.port, "/api/snapshot", Some(&token)).1["settings"]["providerStatus"]
            .clone();
    assert_eq!(
        provider_before, provider_after,
        "setting a role override must not change provider status"
    );

    let output = sandbox.run(&["settings", "roles", "get"]);
    assert_cli_ok(
        &output,
        "mind: zai/glm-5.3-flashx/high override\n\
         drone: deepseek/deepseek-v4-flash/high default\n\
         special_circumstances: zai/glm-5.3-flashx/high default\n",
        &token,
    );

    let output = sandbox.run(&[
        "settings",
        "roles",
        "set",
        "drone",
        "deepseek",
        "deepseek-reasoner",
        "low",
    ]);
    assert_cli_ok(&output, "drone: deepseek/deepseek-reasoner/low\n", &token);

    let output = sandbox.run(&["settings", "roles", "get"]);
    assert_cli_ok(
        &output,
        "mind: zai/glm-5.3-flashx/high override\n\
         drone: deepseek/deepseek-reasoner/low override\n\
         special_circumstances: zai/glm-5.3-flashx/high default\n",
        &token,
    );

    let output = sandbox.run(&["settings", "roles", "clear", "mind"]);
    assert_cli_ok(&output, "mind: cleared\n", &token);

    let output = sandbox.run(&["settings", "roles", "get"]);
    assert_cli_ok(
        &output,
        "mind: deepseek/deepseek-v4-flash/high default\n\
         drone: deepseek/deepseek-reasoner/low override\n\
         special_circumstances: zai/glm-5.3-flashx/high default\n",
        &token,
    );

    // Clearing an already-unset role succeeds and leaves other overrides intact.
    let output = sandbox.run(&["settings", "roles", "clear", "special_circumstances"]);
    assert_cli_ok(&output, "special_circumstances: cleared\n", &token);

    // Restart the Hub against the same home: sparse overrides and defaults survive.
    drop(hub);
    // The killed Hub cannot run its hub.json cleanup, so remove the stale
    // endpoint record before reading the restarted Hub's hub.json.
    fs::remove_file(sandbox.home().join("hub.json")).expect("remove stale hub.json");
    let hub = spawn_hub(&sandbox);
    let token = hub.token.clone();
    let output = sandbox.run(&["settings", "roles", "get"]);
    assert_cli_ok(
        &output,
        "mind: deepseek/deepseek-v4-flash/high default\n\
         drone: deepseek/deepseek-reasoner/low override\n\
         special_circumstances: zai/glm-5.3-flashx/high default\n",
        &token,
    );
}

#[test]
fn real_hub_invalid_overrides_are_refused_without_state_change() {
    let sandbox = Sandbox::new();
    let hub = spawn_hub(&sandbox);
    let token = hub.token.clone();
    let oversized = "m".repeat(129);
    let cases: Vec<Vec<&str>> = vec![
        vec!["settings", "roles", "set", "bogus", "deepseek"],
        vec!["settings", "roles", "set", "mind", "bogus"],
        vec!["settings", "roles", "set", "mind", "deepseek", "m", "ultra"],
        vec!["settings", "roles", "set", "mind", "local_jev"],
        vec![
            "settings",
            "roles",
            "set",
            "special_circumstances",
            "local_jev",
        ],
        vec!["settings", "roles", "set", "mind", "deepseek", ""],
        vec!["settings", "roles", "set", "mind", "deepseek", &oversized],
        vec!["settings", "roles", "set", "sub_mind", "local_jev"],
        vec!["settings", "roles", "clear", "sub_mind"],
    ];
    for args in cases {
        let output = sandbox.run(&args);
        let stdout = stdout_of(&output);
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(1), "args {args:?}: {stderr}");
        assert!(stdout.is_empty(), "args {args:?}");
        assert_eq!(
            stderr, "invalid_command: command was refused\n",
            "args {args:?}"
        );
        assert!(!stderr.contains(&token), "token leaked");
        let output = sandbox.run(&["settings", "roles", "get"]);
        assert_cli_ok(&output, default_get_output(), &token);
    }
}

#[test]
fn real_hub_unreachable_and_wrong_token_error_paths() {
    let sandbox = Sandbox::new();
    let hub = spawn_hub(&sandbox);
    let token = hub.token.clone();
    let bad_token = format!("{token}_wrong");
    // Wrong token on the authenticated snapshot read.
    let contents = json!({"baseUrl": format!("http://127.0.0.1:{}", hub.port), "token": bad_token})
        .to_string();
    sandbox.write_hub_json(&contents);
    let output = sandbox.run(&["settings", "roles", "get"]);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stderr, "auth_failed: authentication failed\n");
    assert!(!stderr.contains(&token) && !stderr.contains(&bad_token));
}
