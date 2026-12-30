//! Fake-Hub and real-Hub smoke tests for `tessik-cli card answer`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

use serde_json::{Value, json};
use tempfile::TempDir;
use tessik_contract::{CardActionAuthoring, CardAuthoring};
use tessik_core::{CardAuthorScope, CardIds};
use tessik_store::Store;

#[cfg(not(target_os = "linux"))]
mod common;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const CLI_BIN: &str = env!("CARGO_BIN_EXE_tessik-cli");
const CARD_ID: &str = "0190d8f0-0000-7000-8000-000000000101";
const ACTION_ID: &str = "approve";
const RESOLUTION_ID: &str = "0190d8f0-0000-7000-8000-000000000103";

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
        let requests = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let handler: FakeHandler = Arc::new(handler);

        let thread_requests = Arc::clone(&requests);
        let thread_shutdown = Arc::clone(&shutdown);
        let handle = thread::spawn(move || {
            while !thread_shutdown.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    break;
                };
                if thread_shutdown.load(Ordering::SeqCst) {
                    break;
                }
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
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(200));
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
fn answer_posts_exact_command_with_no_answers_and_prints_card_and_resolution() {
    let sandbox = Sandbox::new();
    let token = format!("card_answer_token_{}", std::process::id());
    let server = command_server(json!({
        "type": "card_answered",
        "content": {"cardId": CARD_ID, "resolutionId": RESOLUTION_ID}
    }));
    write_hub_json_for(&sandbox, &server.base_url(), &token);

    let output = sandbox.run(&["card", "answer", CARD_ID, ACTION_ID]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(stdout, format!("{CARD_ID}: answered {RESOLUTION_ID}\n"));
    assert!(!stdout.contains(&token) && !stderr.contains(&token));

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
        Some(format!("Bearer {token}").as_str())
    );
    assert_eq!(post.header_values("authorization").len(), 1);

    let body = post.json_body();
    let command_id = body["commandId"].as_str().expect("commandId");
    assert_uuid_v7(command_id);
    assert_eq!(
        body["command"],
        json!({
            "type": "answer_card",
            "content": {"cardId": CARD_ID, "actionId": ACTION_ID}
        }),
        "answers must stay absent from the command body"
    );
    assert_eq!(body.as_object().expect("body object").len(), 2);
    let content = body["command"]["content"].as_object().expect("content");
    assert!(!content.contains_key("answers"));
}

#[test]
fn command_ids_are_fresh_uuidv7_across_invocations() {
    let sandbox = Sandbox::new();
    let server = command_server(json!({
        "type": "card_answered",
        "content": {"cardId": CARD_ID, "resolutionId": RESOLUTION_ID}
    }));
    write_hub_json_for(&sandbox, &server.base_url(), "fresh_card_ids_token");

    for _ in 0..2 {
        let output = sandbox.run(&["card", "answer", CARD_ID, ACTION_ID]);
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
        assert_eq!(stderr, "");
        assert_eq!(
            stdout_of(&output),
            format!("{CARD_ID}: answered {RESOLUTION_ID}\n")
        );
    }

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
    assert_ne!(
        first_id, second_id,
        "each invocation must use a distinct commandId"
    );
}

#[test]
fn invalid_usage_is_typed_lists_card_answer_and_sends_no_requests() {
    let sandbox = Sandbox::new();
    let server = FakeServer::start(|_| not_found());
    write_hub_json_for(&sandbox, &server.base_url(), "card_usage_token");
    let cases: Vec<Vec<&str>> = vec![
        vec!["card"],
        vec!["card", "answer"],
        vec!["card", "answer", CARD_ID],
        vec!["card", "answer", CARD_ID, ACTION_ID, "extra"],
        vec!["card", "answer", CARD_ID, ACTION_ID, ""],
        vec!["card", "submit", CARD_ID, ACTION_ID],
        vec!["card", "answer", CARD_ID, "default", "extra"],
    ];
    for args in cases {
        let output = sandbox.run(&args);
        let stdout = stdout_of(&output);
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(1), "args {args:?}: {stderr}");
        assert!(stdout.is_empty(), "args {args:?}");
        assert!(
            stderr.starts_with("invalid_usage: usage: tessik-cli status | settings roles get |"),
            "args {args:?}: unexpected stderr: {stderr}"
        );
        assert!(
            stderr.ends_with(" | project set-default-repo <project_id> [<repo_id>]\n"),
            "args {args:?}: usage must list every command through the repository surface: {stderr}"
        );
        assert!(!stderr.contains("card_usage_token"));
    }
    assert_eq!(
        server.requests().len(),
        0,
        "usage errors must not touch the Hub"
    );
}

#[test]
fn command_errors_map_to_typed_codes_without_leaking_body_or_token() {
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
        (
            403_u16,
            "forbidden",
            "hub forbade the request",
            "hub_forbidden: hub forbade the request\n",
        ),
    ];
    for (status, code, message, expected_stderr) in cases {
        let sandbox = Sandbox::new();
        let token = format!("card_error_token_{}_{}", code, std::process::id());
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
            _ => not_found(),
        });
        write_hub_json_for(&sandbox, &server.base_url(), &token);

        let output = sandbox.run(&["card", "answer", CARD_ID, ACTION_ID]);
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
    let token_marker = format!("card_mismatch_token_{}", std::process::id());

    // Wrong result variant.
    let sandbox = Sandbox::new();
    let server = command_server(json!({
        "type": "card_withdrawn",
        "content": {"cardId": CARD_ID}
    }));
    write_hub_json_for(&sandbox, &server.base_url(), &token_marker);
    let output = sandbox.run(&["card", "answer", CARD_ID, ACTION_ID]);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert_eq!(
        stderr,
        "invalid_response: hub returned an invalid response\n"
    );
    assert!(!stderr.contains(&token_marker));

    // Mismatched command id.
    let sandbox = Sandbox::new();
    let server = FakeServer::start(|request| match request.path.as_str() {
        "/api/meta" => meta_ok(),
        "/api/commands" => http_json(
            200,
            &json!({
                "commandId": "0190d8f0-0000-7000-8000-00000000ffff",
                "result": {
                    "type": "card_answered",
                    "content": {"cardId": CARD_ID, "resolutionId": RESOLUTION_ID}
                }
            }),
        ),
        _ => not_found(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &token_marker);
    let output = sandbox.run(&["card", "answer", CARD_ID, ACTION_ID]);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert_eq!(
        stderr,
        "invalid_response: hub returned an invalid response\n"
    );
    assert!(!stderr.contains(&token_marker));
}

#[test]
fn protocol_mismatch_withholds_token_and_never_posts_a_command() {
    let sandbox = Sandbox::new();
    let token = format!("card_gate_token_{}", std::process::id());
    let server = FakeServer::start(|request| match request.path.as_str() {
        "/api/meta" => http_json(
            200,
            &json!({"hubName": "Fake Hub", "protocolVersion": "2.0.0"}),
        ),
        _ => not_found(),
    });
    write_hub_json_for(&sandbox, &server.base_url(), &token);

    let output = sandbox.run(&["card", "answer", CARD_ID, ACTION_ID]);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert_eq!(
        stderr,
        "protocol_incompatible: hub protocol is incompatible\n"
    );
    assert!(!stderr.contains(&token));

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/api/meta");
    assert!(requests[0].header("authorization").is_none());
}

#[test]
fn missing_hub_json_reports_typed_error_without_creating_it() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(&["card", "answer", CARD_ID, ACTION_ID]);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert_eq!(stderr, "hub_json_missing: hub.json was not found\n");
    assert!(!sandbox.home().join("hub.json").exists());
}

// ---------------------------------------------------------------------------
// Real-Hub end-to-end smoke test
// ---------------------------------------------------------------------------

const REAL_REVISION_ID: &str = "0190d8f0-0000-7000-8000-000000000102";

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
    port: u16,
    token: String,
}

fn read_pipe<R: Read>(pipe: Option<R>) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut out);
    }
    out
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

#[cfg(target_os = "linux")]
fn read_pipe_into<R: Read>(pipe: Option<R>, mut out: Vec<u8>) -> Vec<u8> {
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut out);
    }
    out
}

#[cfg(target_os = "linux")]
fn wait_for_hub_json(child: &mut Child, path: &Path) -> (u16, String) {
    use std::os::fd::AsFd;

    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify};

    let home = path.parent().expect("hub.json parent");
    fs::create_dir_all(home).expect("create hub home");
    let inotify = Inotify::init(InitFlags::empty()).expect("init hub.json watch");
    inotify
        .add_watch(home, AddWatchFlags::IN_CREATE | AddWatchFlags::IN_MOVED_TO)
        .expect("watch hub.json directory");
    let mut captured_stderr = Vec::new();
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Ok(bytes) = fs::read(path)
            && let Some(parsed) = parse_hub_json(&bytes)
        {
            return parsed;
        }
        if let Some(status) = child.try_wait().expect("poll hub process") {
            let stderr = read_pipe_into(child.stderr.take(), captured_stderr);
            let stdout = read_pipe(child.stdout.take());
            panic!(
                "hub exited before writing usable hub.json: {status}\nstderr: {}\nstdout: {}",
                String::from_utf8_lossy(&stderr),
                String::from_utf8_lossy(&stdout)
            );
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let _ = child.kill();
            let _ = child.wait();
            let stderr = read_pipe_into(child.stderr.take(), captured_stderr);
            let stdout = read_pipe(child.stdout.take());
            panic!(
                "timed out waiting for hub.json\nstderr: {}\nstdout: {}",
                String::from_utf8_lossy(&stderr),
                String::from_utf8_lossy(&stdout)
            );
        }

        let timeout_ms = u16::try_from(remaining.as_millis().clamp(1, u128::from(u16::MAX)))
            .expect("poll timeout fits u16");
        let (json_event, stderr_event) = {
            let mut fds = Vec::with_capacity(2);
            fds.push(PollFd::new(inotify.as_fd(), PollFlags::POLLIN));
            if let Some(pipe) = child.stderr.as_ref() {
                fds.push(PollFd::new(
                    pipe.as_fd(),
                    PollFlags::POLLIN | PollFlags::POLLHUP,
                ));
            }
            let ready = poll(&mut fds, PollTimeout::from(timeout_ms)).expect("poll hub readiness");
            if ready == 0 {
                continue;
            }
            let json_event = fds[0]
                .revents()
                .is_some_and(|events| events.contains(PollFlags::POLLIN));
            let stderr_event = fds.get(1).and_then(PollFd::revents).is_some_and(|events| {
                events.intersects(PollFlags::POLLIN | PollFlags::POLLHUP | PollFlags::POLLERR)
            });
            (json_event, stderr_event)
        };
        if json_event {
            let _ = inotify.read_events().expect("read hub.json watch events");
        }
        if stderr_event && let Some(pipe) = child.stderr.as_mut() {
            let mut chunk = [0u8; 4096];
            match pipe.read(&mut chunk) {
                Ok(0) => child.stderr = None,
                Ok(read) => captured_stderr.extend_from_slice(&chunk[..read]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => child.stderr = None,
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn wait_for_hub_json(child: &mut Child, path: &Path) -> (u16, String) {
    common::wait_for_poll(STARTUP_TIMEOUT, || {
        if let Ok(bytes) = fs::read(path)
            && let Some(parsed) = parse_hub_json(&bytes)
        {
            return Some(parsed);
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
        None
    })
    .unwrap_or_else(|| {
        let _ = child.kill();
        let _ = child.wait();
        let stderr = read_pipe(child.stderr.take());
        let stdout = read_pipe(child.stdout.take());
        panic!(
            "timed out waiting for hub.json\nstderr: {}\nstdout: {}",
            String::from_utf8_lossy(&stderr),
            String::from_utf8_lossy(&stdout)
        )
    })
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
    cmd.env("HOME", &sandbox.fake_home);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawn tessik-hub");
    let hub_json_path = sandbox.home().join("hub.json");
    let (port, token) = wait_for_hub_json(&mut child, &hub_json_path);
    // hub.json is written after the loopback listener is bound, so the CLI's
    // own connection/request waits for the serving task without an extra probe.

    RealHub {
        _process: HubProcess { child: Some(child) },
        port,
        token,
    }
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

fn seed_card(sandbox: &Sandbox) {
    fs::create_dir_all(sandbox.home()).expect("create temp home");
    let store = Store::open(&sandbox.home().join("hub.db")).expect("open store for seeding");
    let authoring = CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "Smoke card".to_string(),
        body: "Smoke card body".to_string(),
        actions: vec![CardActionAuthoring {
            id: ACTION_ID.to_string(),
            label: "Approve".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: None,
        }],
        evidence: None,
    };
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &authoring,
            CardIds {
                card_id: CARD_ID.to_string(),
                revision_id: REAL_REVISION_ID.to_string(),
            },
            1_700_000_000_000,
        )
        .expect("emit card for smoke test");
    store.close_clean().expect("close seeded store");
}

#[test]
fn real_hub_card_answer_prints_resolution_and_maps_repeat_answer_conflict() {
    let sandbox = Sandbox::new();
    seed_card(&sandbox);
    let hub = spawn_hub(&sandbox);
    let token = hub.token.clone();

    let output = sandbox.run(&["card", "answer", CARD_ID, ACTION_ID]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    let prefix = format!("{CARD_ID}: answered ");
    let resolution_id = stdout
        .strip_prefix(&prefix)
        .and_then(|rest| rest.strip_suffix('\n'))
        .unwrap_or_else(|| panic!("unexpected stdout: {stdout:?}"));
    assert_uuid_v7(resolution_id);
    assert!(!stdout.contains(&token) && !stderr.contains(&token));

    let (status, card) = raw_get_json(hub.port, &format!("/api/cards/{CARD_ID}"), Some(&token));
    assert_eq!(status, 200);
    assert_eq!(card["id"], CARD_ID);
    assert_eq!(card["status"], "answered");
    assert_eq!(card["currentRevisionId"], REAL_REVISION_ID);
    assert!(card["answeredAt"].is_string());

    let output = sandbox.run(&["card", "answer", CARD_ID, ACTION_ID]);
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty());
    assert_eq!(stderr, "conflict: command conflicted\n");
    assert!(!stderr.contains(&token));
}
