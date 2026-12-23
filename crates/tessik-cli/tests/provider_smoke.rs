//! Fake-Hub smoke tests for `tessik-cli provider status` and
//! `tessik-cli provider key save|remove|verify`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;

const CLI_BIN: &str = env!("CARGO_BIN_EXE_tessik-cli");
const RECORD_ID: &str = "0190d8f0-0000-7000-8000-000000000001";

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

    fn run_with_stdin(&self, args: &[&str], input: &[u8]) -> Output {
        let mut cmd = self.cli();
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn tessik-cli");
        {
            let mut stdin = child.stdin.take().expect("stdin pipe");
            // The CLI rejects usage errors before reading stdin, so the write
            // can race the child exiting and fail with BrokenPipe.
            if let Err(error) = stdin.write_all(input) {
                assert_eq!(
                    error.kind(),
                    std::io::ErrorKind::BrokenPipe,
                    "write stdin: {error}"
                );
            }
        }
        child.wait_with_output().expect("wait tessik-cli")
    }

    fn write_hub_json(&self, contents: &str) {
        fs::create_dir_all(&self.home).expect("create temp home");
        fs::write(self.home.join("hub.json"), contents).expect("write hub.json");
    }

    fn home(&self) -> &Path {
        &self.home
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
        503 => "Service Unavailable",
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

fn not_found() -> Vec<u8> {
    http_json(
        404,
        &json!({"error": {"code": "not_found", "message": "not found", "retryable": false}}),
    )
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
        _ => not_found(),
    })
}

#[test]
fn status_prints_sanitized_provider_status_entries() {
    let sandbox = Sandbox::new();
    let token = format!("provider_status_token_{}", std::process::id());
    let mut settings = default_settings();
    settings["providerStatus"] = json!([
        {"provider": "deepseek", "configured": true, "verification": "verified"},
        {"provider": "zai", "configured": false, "verification": "rejected"}
    ]);
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/snapshot" => snapshot_json(settings.clone()),
        _ => not_found(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &token);

    let output = sandbox.run(&["provider", "status"]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        "deepseek: configured=yes verification=verified\n\
         zai: configured=no verification=rejected\n"
    );
    assert!(!stdout.contains(&token) && !stderr.contains(&token));
    assert!(!stdout.contains("checkedAt"));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/api/meta");
    assert!(requests[0].header("authorization").is_none());
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].path, "/api/snapshot");
    assert_eq!(
        requests[1].header("authorization"),
        Some(format!("Bearer {token}").as_str())
    );
}

#[test]
fn save_reads_key_from_stdin_posts_exact_command_and_prints_sanitized_status() {
    let sandbox = Sandbox::new();
    let token = format!("provider_save_token_{}", std::process::id());
    let sentinel = format!("sk-save-sentinel-{}", std::process::id());
    let server = command_server(json!({
        "type": "provider_key_saved",
        "content": {"provider": "deepseek", "configured": true, "verification": "verified"}
    }));
    write_hub_json_for(&sandbox, &server.base_url(), &token);

    let input = format!("{sentinel}\r\n");
    let output = sandbox.run_with_stdin(&["provider", "key", "save", "deepseek"], input.as_bytes());
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(stdout, "deepseek: configured=yes verification=verified\n");
    assert!(!stdout.contains(&sentinel) && !stderr.contains(&sentinel));
    assert!(!stdout.contains(&token) && !stderr.contains(&token));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/api/meta");
    assert!(requests[0].header("authorization").is_none());

    let post = &requests[1];
    assert_eq!(post.method, "POST");
    assert_eq!(post.path, "/api/commands");
    assert_eq!(
        post.header("authorization"),
        Some(format!("Bearer {token}").as_str())
    );
    assert_eq!(post.header("content-type"), Some("application/json"));
    assert!(post.header("origin").is_none());
    let expected_length = post.body.len().to_string();
    assert_eq!(
        post.header("content-length"),
        Some(expected_length.as_str())
    );

    let body = post.json_body();
    let command_id = body["commandId"].as_str().expect("commandId");
    assert_uuid_v7(command_id);
    assert_eq!(
        body["command"],
        json!({
            "type": "save_provider_key",
            "content": {"provider": "deepseek", "key": sentinel.clone()}
        })
    );
    assert_eq!(body.as_object().expect("body object").len(), 2);
}

#[test]
fn save_strips_only_trailing_crlf() {
    let sandbox = Sandbox::new();
    let sentinel = format!("  spaced-provider-key-{}  ", std::process::id());
    let server = command_server(json!({
        "type": "provider_key_saved",
        "content": {"provider": "zai", "configured": true, "verification": "verified"}
    }));
    write_hub_json_for(&sandbox, &server.base_url(), "spaced_key_token");

    let input = format!("{sentinel}\r\n");
    let output = sandbox.run_with_stdin(&["provider", "key", "save", "zai"], input.as_bytes());
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&output)
    );
    assert_eq!(
        stdout_of(&output),
        "zai: configured=yes verification=verified\n"
    );

    let requests = server.requests();
    let body = requests[1].json_body();
    assert_eq!(
        body["command"]["content"],
        json!({"provider": "zai", "key": sentinel.clone()})
    );
}

#[test]
fn save_rejects_empty_or_whitespace_stdin_without_any_request() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(|_| not_found());
    write_hub_json_for(&sandbox, &server.base_url(), "empty_stdin_token");

    for input in ["", "\n", "\r\n", "   \n", "\t \r\n"] {
        let output =
            sandbox.run_with_stdin(&["provider", "key", "save", "deepseek"], input.as_bytes());
        let stderr = stderr_of(&output);
        assert_eq!(
            output.status.code(),
            Some(1),
            "input {input:?}: unexpected stderr: {stderr}"
        );
        assert!(stdout_of(&output).is_empty(), "input {input:?}");
        assert_eq!(
            stderr, "invalid_provider_key: provider key must be a non-empty single line\n",
            "input {input:?}"
        );
    }
    assert_eq!(server.requests().len(), 0);
}

#[test]
fn remove_posts_exact_command_and_prints_sanitized_status() {
    let sandbox = Sandbox::new();
    let token = format!("provider_remove_token_{}", std::process::id());
    let server = command_server(json!({
        "type": "provider_key_removed",
        "content": {"provider": "zai", "configured": false, "verification": "unverified"}
    }));
    write_hub_json_for(&sandbox, &server.base_url(), &token);

    let output = sandbox.run(&["provider", "key", "remove", "zai"]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(stdout, "zai: configured=no verification=unverified\n");
    assert!(!stdout.contains(&token));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let post = &requests[1];
    assert_eq!(post.method, "POST");
    assert_eq!(post.path, "/api/commands");
    assert_eq!(
        post.header("authorization"),
        Some(format!("Bearer {token}").as_str())
    );
    let body = post.json_body();
    assert_uuid_v7(body["commandId"].as_str().expect("commandId"));
    assert_eq!(
        body["command"],
        json!({"type": "remove_provider_key", "content": {"provider": "zai"}})
    );
    assert_eq!(body.as_object().expect("body object").len(), 2);
}

#[test]
fn verify_posts_exact_command_and_prints_sanitized_status() {
    let sandbox = Sandbox::new();
    let token = format!("provider_verify_token_{}", std::process::id());
    let server = command_server(json!({
        "type": "provider_key_verified",
        "content": {"provider": "deepseek", "configured": true, "verification": "verified"}
    }));
    write_hub_json_for(&sandbox, &server.base_url(), &token);

    let output = sandbox.run(&["provider", "key", "verify", "deepseek"]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(stdout, "deepseek: configured=yes verification=verified\n");
    assert!(!stdout.contains(&token));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let post = &requests[1];
    assert_eq!(post.method, "POST");
    assert_eq!(post.path, "/api/commands");
    assert_eq!(
        post.header("authorization"),
        Some(format!("Bearer {token}").as_str())
    );
    let body = post.json_body();
    assert_uuid_v7(body["commandId"].as_str().expect("commandId"));
    assert_eq!(
        body["command"],
        json!({"type": "verify_provider_key", "content": {"provider": "deepseek"}})
    );
    assert_eq!(body.as_object().expect("body object").len(), 2);
}

#[test]
fn command_ids_are_fresh_uuidv7_across_invocations() {
    let sandbox = Sandbox::new();
    let server = command_server(json!({
        "type": "provider_key_verified",
        "content": {"provider": "deepseek", "configured": true, "verification": "verified"}
    }));
    write_hub_json_for(&sandbox, &server.base_url(), "fresh_ids_token");

    let first = sandbox.run(&["provider", "key", "verify", "deepseek"]);
    let second = sandbox.run(&["provider", "key", "verify", "deepseek"]);
    assert_eq!(
        first.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&first)
    );
    assert_eq!(
        second.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(&second)
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    let first_id = requests[1].json_body()["commandId"]
        .as_str()
        .expect("first commandId")
        .to_string();
    let second_id = requests[3].json_body()["commandId"]
        .as_str()
        .expect("second commandId")
        .to_string();
    assert_uuid_v7(&first_id);
    assert_uuid_v7(&second_id);
    assert_ne!(first_id, second_id);
}

#[test]
fn invalid_provider_and_argv_key_attempts_are_usage_errors_with_no_requests() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(|_| not_found());
    write_hub_json_for(&sandbox, &server.base_url(), "usage_error_token");
    let sentinel = format!("sk-argv-sentinel-{}", std::process::id());

    let save_argv_key = [
        "provider",
        "key",
        "save",
        "deepseek",
        "--key",
        sentinel.as_str(),
    ];
    let save_flag_provider = ["provider", "key", "save", "--key", sentinel.as_str()];
    let cases: Vec<(Vec<&str>, Option<&str>)> = vec![
        (
            vec!["provider", "key", "save", "local_jev"],
            Some(sentinel.as_str()),
        ),
        (vec!["provider", "key", "remove", "local_jev"], None),
        (vec!["provider", "key", "verify", "local_jev"], None),
        (vec!["provider", "key", "save", "unknown"], None),
        (vec!["provider", "key", "remove", "unknown"], None),
        (vec!["provider", "key", "verify", "--key"], None),
        (vec!["provider", "key", "save"], None),
        (vec!["provider", "key", "remove"], None),
        (vec!["provider", "key", "verify", "deepseek", "extra"], None),
        (vec!["provider", "key", "save", "deepseek", "extra"], None),
        (vec!["provider", "key", "save", sentinel.as_str()], None),
        (save_argv_key.to_vec(), None),
        (save_flag_provider.to_vec(), None),
        (vec!["provider", "status", "extra"], None),
        (vec!["provider"], None),
        (vec!["provider", "key"], None),
        (vec!["provider", "key", "reset", "deepseek"], None),
    ];
    for (args, input) in cases {
        let output = match input {
            Some(data) => sandbox.run_with_stdin(&args, data.as_bytes()),
            None => sandbox.run(&args),
        };
        let stdout = stdout_of(&output);
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(1), "args {args:?}: {stderr}");
        assert!(stdout.is_empty(), "args {args:?}");
        assert!(
            stderr.starts_with("invalid_usage: usage: tessik-cli status | settings roles get |"),
            "args {args:?}: unexpected stderr: {stderr}"
        );
        assert!(!stderr.contains(&sentinel) && !stdout.contains(&sentinel));
    }
    assert_eq!(server.requests().len(), 0);
}

#[test]
fn keychain_errors_map_to_typed_codes_without_leaking_key_or_body() {
    let sentinel = format!("sk-keychain-sentinel-{}", std::process::id());
    for (code, expected_stderr) in [
        (
            "keychain_unavailable",
            "keychain_unavailable: OS keychain is unavailable\n",
        ),
        (
            "keychain_failure",
            "keychain_failure: OS keychain operation failed\n",
        ),
    ] {
        let sandbox = Sandbox::new();
        let token = format!("keychain_token_{code}_{}", std::process::id());
        let message = format!("keychain error for {sentinel} at /secret/path");
        let code_owned = code.to_string();
        let server = FakeServer::start(move |request| match request.path.as_str() {
            "/api/meta" => meta_ok(),
            "/api/commands" => http_json(
                503,
                &json!({
                    "error": {
                        "code": code_owned,
                        "message": message,
                        "retryable": false
                    }
                }),
            ),
            _ => not_found(),
        });
        write_hub_json_for(&sandbox, &server.base_url(), &token);

        let input = format!("{sentinel}\n");
        let save =
            sandbox.run_with_stdin(&["provider", "key", "save", "deepseek"], input.as_bytes());
        let remove = sandbox.run(&["provider", "key", "remove", "deepseek"]);
        let verify = sandbox.run(&["provider", "key", "verify", "deepseek"]);
        for output in [&save, &remove, &verify] {
            let stdout = stdout_of(output);
            let stderr = stderr_of(output);
            assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
            assert!(stdout.is_empty());
            assert_eq!(stderr, expected_stderr);
            assert!(!stderr.contains(&sentinel));
            assert!(!stderr.contains("/secret/path"));
            assert!(!stderr.contains(&token));
            assert!(!stdout.contains(&sentinel));
        }
    }
}

#[test]
fn mismatched_command_id_or_result_variant_is_invalid_response() {
    let sentinel = format!("sk-mismatch-sentinel-{}", std::process::id());
    let input = format!("{sentinel}\n");

    // Wrong result variant for save.
    let sandbox = Sandbox::new();
    let server = command_server(json!({
        "type": "provider_key_removed",
        "content": {"provider": "deepseek", "configured": false, "verification": "unverified"}
    }));
    write_hub_json_for(&sandbox, &server.base_url(), "mismatch_variant_token");
    let output = sandbox.run_with_stdin(&["provider", "key", "save", "deepseek"], input.as_bytes());
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert_eq!(
        stderr,
        "invalid_response: hub returned an invalid response\n"
    );
    assert!(!stderr.contains(&sentinel));

    // Mismatched command id.
    let sandbox = Sandbox::new();
    let server = FakeServer::start(|request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => http_json(
            200,
            &json!({
                "commandId": "0190d8f0-0000-7000-8000-00000000ffff",
                "result": {
                    "type": "provider_key_saved",
                    "content": {
                        "provider": "deepseek",
                        "configured": true,
                        "verification": "verified"
                    }
                }
            }),
        ),
        _ => not_found(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), "mismatch_id_token");
    let output = sandbox.run_with_stdin(&["provider", "key", "save", "deepseek"], input.as_bytes());
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert_eq!(
        stderr,
        "invalid_response: hub returned an invalid response\n"
    );
    assert!(!stderr.contains(&sentinel));
}

#[test]
fn protocol_mismatch_withholds_token_and_stdin_key() {
    let sandbox = Sandbox::new();
    let token = format!("provider_gate_token_{}", std::process::id());
    let sentinel = format!("sk-gated-sentinel-{}", std::process::id());
    let server = FakeServer::start(|request| match request.path.as_str() {
        "/api/meta" => http_json(
            200,
            &json!({"hubName": "Fake Hub", "protocolVersion": "2.0.0"}),
        ),
        _ => not_found(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &token);

    let input = format!("{sentinel}\n");
    let output = sandbox.run_with_stdin(&["provider", "key", "save", "deepseek"], input.as_bytes());
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert_eq!(
        stderr,
        "protocol_incompatible: hub protocol is incompatible\n"
    );
    assert!(!stderr.contains(&sentinel) && !stderr.contains(&token));

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/api/meta");
    assert!(requests[0].header("authorization").is_none());
}

#[test]
fn provider_status_missing_hub_json_reports_typed_error() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(&["provider", "status"]);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert_eq!(stderr, "hub_json_missing: hub.json was not found\n");
    assert!(!sandbox.home().join("hub.json").exists());
}
