//! Real-process smoke tests for `tessik-cli status`.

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

const HUB_JSON_LIMIT_BYTES: usize = 64 * 1024;
const RESPONSE_HEADER_LIMIT_BYTES: usize = 64 * 1024;
const RESPONSE_BODY_LIMIT_BYTES: usize = 16 * 1024 * 1024;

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

    fn run_status(&self) -> Output {
        self.cli()
            .arg("status")
            .output()
            .expect("run tessik-cli status")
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
    process: HubProcess,
    port: u16,
    token: String,
}

impl RealHub {
    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.process.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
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
        process: HubProcess { child: Some(child) },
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
    Some(RecordedRequest {
        method,
        path,
        headers,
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

fn write_hub_json_for_home(sandbox: &Sandbox, base_url: &str, token: &str) {
    let contents = json!({"baseUrl": base_url, "token": token}).to_string();
    sandbox.write_hub_json(&contents);
}

fn valid_settings() -> Value {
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
            {
                "provider": "deepseek",
                "configured": false,
                "verification": "unverified"
            },
            {
                "provider": "zai",
                "configured": false,
                "verification": "unverified"
            }
        ]
    })
}

#[test]
fn success_against_fake_hub_uses_exact_host_no_origin_and_meta_before_authenticated_snapshot() {
    let sandbox = Sandbox::new();
    let marker = format!("fake_token_marker_{}", std::process::id());
    let record_id: &'static str = "0190d8f0-0000-7000-8000-000000000001";
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => http_json(
            200,
            &json!({
                "hubName": "Meta Hub",
                "protocolVersion": "1.2.3",
                "futureField": true
            }),
        ),
        "/api/snapshot" => http_json(
            200,
            &json!({
                "protocolVersion": "1.2.3",
                "recordId": record_id,
                "seq": 42,
                "hubName": "Fake Hub",
                "projects": [],
                "tasks": [],
                "drones": [],
                "sessions": [],
                "cards": [],
                "settings": valid_settings(),
                "devices": [],
                "standingDirections": [],
                "futureField": {"nested": true}
            }),
        ),
        _ => http_json(
            404,
            &json!({"error": {"code": "not_found", "message": "not found", "retryable": false}}),
        ),
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        format!(
            "reachable: true\nhubName: Fake Hub\nprotocolVersion: 1.2.3\nrecordId: {record_id}\ncursor: 42\n"
        )
    );
    assert!(!stdout.contains(&marker), "stdout leaked token");
    assert!(!stderr.contains(&marker), "stderr leaked token");

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "expected meta then snapshot requests");
    let host = format!("127.0.0.1:{}", server.port());
    let meta = &requests[0];
    assert_eq!(meta.method, "GET");
    assert_eq!(meta.path, "/api/meta");
    assert_eq!(meta.header("host"), Some(host.as_str()));
    assert_eq!(meta.header_values("host"), vec![host.as_str()]);
    assert!(meta.header("origin").is_none(), "meta must not send Origin");
    assert!(
        meta.header("authorization").is_none(),
        "meta must be unauthenticated"
    );

    let snapshot = &requests[1];
    assert_eq!(snapshot.method, "GET");
    assert_eq!(snapshot.path, "/api/snapshot");
    assert_eq!(snapshot.header("host"), Some(host.as_str()));
    assert_eq!(snapshot.header_values("host"), vec![host.as_str()]);
    assert!(
        snapshot.header("origin").is_none(),
        "snapshot must not send Origin"
    );
    assert_eq!(
        snapshot.header("authorization"),
        Some(format!("Bearer {marker}").as_str())
    );
    assert_eq!(snapshot.header_values("authorization").len(), 1);
}

#[test]
fn success_against_real_hub_reports_live_values_and_hides_token() {
    let sandbox = Sandbox::new();
    let hub = spawn_hub(&sandbox);
    let (status, snapshot) = raw_get_json(hub.port, "/api/snapshot", Some(&hub.token));
    assert_eq!(status, 200, "snapshot read failed: {snapshot}");
    let expected = format!(
        "reachable: true\nhubName: {}\nprotocolVersion: {}\nrecordId: {}\ncursor: {}\n",
        snapshot["hubName"].as_str().expect("snapshot hubName"),
        snapshot["protocolVersion"]
            .as_str()
            .expect("snapshot protocolVersion"),
        snapshot["recordId"].as_str().expect("snapshot recordId"),
        snapshot["seq"].as_u64().expect("snapshot seq"),
    );

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(stdout, expected);
    assert!(
        !stdout.contains(&hub.token) && !stderr.contains(&hub.token),
        "CLI output leaked the Hub bootstrap token"
    );
    drop(hub);
}

#[test]
fn invalid_hub_json_shapes_are_rejected_before_network() {
    let sandbox = Sandbox::new();
    let marker = format!("invalid_token_marker_{}", std::process::id());
    let server = FakeServer::start(|_| {
        http_json(
            200,
            &json!({"hubName": "Tessik", "protocolVersion": "1.0.0"}),
        )
    });
    let base = server.base_url();
    let cases = [
        ("malformed", format!(r#"{{"token":"{marker}""#)),
        ("missing-token", format!(r#"{{"baseUrl":"{base}"}}"#)),
        (
            "extra-field",
            json!({"baseUrl": base, "token": marker, "extra": true}).to_string(),
        ),
        (
            "non-loopback-host",
            json!({"baseUrl": format!("http://localhost:{}", server.port()), "token": marker})
                .to_string(),
        ),
        (
            "non-http-scheme",
            json!({"baseUrl": format!("https://127.0.0.1:{}", server.port()), "token": marker})
                .to_string(),
        ),
        (
            "port-zero",
            json!({"baseUrl": "http://127.0.0.1:0", "token": marker}).to_string(),
        ),
        (
            "port-not-number",
            json!({"baseUrl": "http://127.0.0.1:notaport", "token": marker}).to_string(),
        ),
        (
            "port-leading-zero",
            json!({"baseUrl": format!("http://127.0.0.1:0{}", server.port()), "token": marker})
                .to_string(),
        ),
        (
            "base-url-path",
            json!({"baseUrl": format!("{base}/api"), "token": marker}).to_string(),
        ),
        (
            "token-newline",
            format!(r#"{{"baseUrl":"{base}","token":"bad\ntoken{marker}"}}"#),
        ),
        (
            "non-string-base-url",
            json!({"baseUrl": 1234, "token": marker}).to_string(),
        ),
    ];

    for (name, contents) in cases {
        sandbox.write_hub_json(&contents);
        let output = sandbox.run_status();
        let stdout = stdout_of(&output);
        let stderr = stderr_of(&output);
        assert_eq!(
            output.status.code(),
            Some(1),
            "case {name}: stderr: {stderr}"
        );
        assert!(
            stdout.is_empty(),
            "case {name}: errors must not write stdout"
        );
        assert!(
            stderr.starts_with("hub_json_invalid: "),
            "case {name}: unexpected stderr: {stderr}"
        );
        assert!(
            !stderr.contains(&marker) && !stdout.contains(&marker),
            "case {name}: output leaked token"
        );
    }
    assert!(
        server.requests().is_empty(),
        "invalid hub.json must be rejected before any network request"
    );
}

#[test]
fn hub_json_non_regular_file_is_rejected() {
    let sandbox = Sandbox::new();
    fs::create_dir_all(sandbox.home().join("hub.json")).expect("create hub.json directory");
    let output = sandbox.run_status();
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout_of(&output).is_empty());
    assert!(
        stderr.starts_with("hub_json_invalid: "),
        "unexpected stderr: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn hub_json_symlink_is_rejected() {
    use std::os::unix::fs::symlink;

    let sandbox = Sandbox::new();
    let marker = format!("symlink_marker_{}", std::process::id());
    let server = FakeServer::start(|_| {
        http_json(
            200,
            &json!({"hubName": "Tessik", "protocolVersion": "1.0.0"}),
        )
    });
    let contents = json!({"baseUrl": server.base_url(), "token": marker}).to_string();
    fs::create_dir_all(sandbox.home()).expect("create home");
    fs::write(sandbox.home().join("real-hub.json"), &contents).expect("write target");
    symlink(
        sandbox.home().join("real-hub.json"),
        sandbox.home().join("hub.json"),
    )
    .expect("create symlink");
    let output = sandbox.run_status();
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout_of(&output).is_empty());
    assert!(
        stderr.starts_with("hub_json_invalid: "),
        "unexpected stderr: {stderr}"
    );
    assert!(
        server.requests().is_empty(),
        "symlink hub.json must not be followed"
    );
}

#[test]
fn hub_json_size_limit_is_enforced_without_leaking_token() {
    let sandbox = Sandbox::new();
    let marker = format!("oversized_hub_marker_{}", std::process::id());
    let record_id: &'static str = "0190d8f0-0000-7000-8000-000000000006";
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => http_json(
            200,
            &json!({"hubName": "Boundary Hub", "protocolVersion": "1.0.0"}),
        ),
        _ => http_json(
            200,
            &json!({
                "protocolVersion": "1.0.0",
                "recordId": record_id,
                "seq": 5,
                "hubName": "Boundary Hub",
                "projects": [],
                "tasks": [],
                "drones": [],
                "sessions": [],
                "cards": [],
                "settings": valid_settings(),
                "devices": [],
                "standingDirections": []
            }),
        ),
    });

    let base_contents = json!({"baseUrl": server.base_url(), "token": marker}).to_string();
    assert!(base_contents.len() < HUB_JSON_LIMIT_BYTES);
    let at_limit = format!(
        "{base_contents}{}",
        " ".repeat(HUB_JSON_LIMIT_BYTES - base_contents.len())
    );
    fs::create_dir_all(sandbox.home()).expect("create temp home");
    fs::write(sandbox.home().join("hub.json"), &at_limit).expect("write boundary hub.json");

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert!(stdout.contains("hubName: Boundary Hub"), "stdout: {stdout}");
    assert!(!stdout.contains(&marker) && !stderr.contains(&marker));

    let requests_at_limit = server.requests().len();
    let over_limit = format!("{at_limit} ");
    fs::write(sandbox.home().join("hub.json"), &over_limit).expect("write oversized hub.json");

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty(), "errors must not write stdout");
    assert!(
        stderr.starts_with("hub_json_invalid: "),
        "unexpected stderr: {stderr}"
    );
    assert!(
        !stderr.contains(&marker) && !stdout.contains(&marker),
        "oversized hub.json leaked token"
    );
    assert_eq!(
        server.requests().len(),
        requests_at_limit,
        "oversized hub.json must be rejected before any network request"
    );
}

#[test]
fn unreachable_hub_reports_typed_error_without_leaking_token() {
    let sandbox = Sandbox::new();
    let mut hub = spawn_hub(&sandbox);
    let token = hub.token.clone();
    hub.stop();

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty(), "errors must not write stdout");
    assert!(
        stderr.starts_with("hub_unreachable: "),
        "unexpected stderr: {stderr}"
    );
    assert!(
        !stderr.contains(&token) && !stdout.contains(&token),
        "unreachable error leaked token"
    );
}

#[test]
fn wrong_token_against_real_hub_reports_auth_failed_without_leaking_tokens() {
    let sandbox = Sandbox::new();
    let hub = spawn_hub(&sandbox);
    let real_token = hub.token.clone();
    let wrong_marker = format!("wrong_token_marker_{}", std::process::id());
    write_hub_json_for_home(&sandbox, &hub.base_url(), &wrong_marker);

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty(), "errors must not write stdout");
    assert!(
        stderr.starts_with("auth_failed: "),
        "unexpected stderr: {stderr}"
    );
    assert!(!stderr.contains(&wrong_marker), "stderr leaked wrong token");
    assert!(!stderr.contains(&real_token), "stderr leaked real token");
    assert!(!stdout.contains(&wrong_marker) && !stdout.contains(&real_token));
    drop(hub);
}

#[test]
fn forbidden_response_reports_hub_forbidden_without_echoing_body() {
    let sandbox = Sandbox::new();
    let marker = format!("forbidden_marker_{}", std::process::id());
    let marker_for_server = marker.clone();
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => http_json(
            200,
            &json!({"hubName": "Tessik", "protocolVersion": "1.0.0"}),
        ),
        _ => http_json(
            403,
            &json!({
                "error": {
                    "code": "forbidden",
                    "message": format!("forbidden {marker_for_server}"),
                    "retryable": false
                }
            }),
        ),
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty());
    assert!(
        stderr.starts_with("hub_forbidden: "),
        "unexpected stderr: {stderr}"
    );
    assert!(!stderr.contains(&marker) && !stdout.contains(&marker));
}

#[test]
fn protocol_major_mismatch_in_meta_reports_protocol_incompatible_and_withholds_token() {
    let sandbox = Sandbox::new();
    let marker = format!("meta_mismatch_marker_{}", std::process::id());
    let server = FakeServer::start(|request| match request.path.as_str() {
        "/api/meta" => http_json(
            200,
            &json!({"hubName": "Future Hub", "protocolVersion": "2.0.0"}),
        ),
        _ => http_json(
            200,
            &json!({
                "protocolVersion": "2.0.0",
                "recordId": "0190d8f0-0000-7000-8000-000000000002",
                "seq": 7,
                "hubName": "Future Hub",
                "projects": [],
                "tasks": [],
                "drones": [],
                "sessions": [],
                "cards": [],
                "settings": valid_settings(),
                "devices": [],
                "standingDirections": []
            }),
        ),
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty());
    assert!(
        stderr.starts_with("protocol_incompatible: "),
        "unexpected stderr: {stderr}"
    );
    assert!(!stderr.contains(&marker) && !stdout.contains(&marker));

    let requests = server.requests();
    assert_eq!(
        requests.len(),
        1,
        "incompatible meta must stop before snapshot"
    );
    assert_eq!(requests[0].path, "/api/meta");
    assert!(
        requests[0].header("authorization").is_none(),
        "meta probe must not carry the bearer token"
    );
}

#[test]
fn protocol_major_mismatch_in_snapshot_reports_protocol_incompatible() {
    let sandbox = Sandbox::new();
    let marker = format!("snapshot_mismatch_marker_{}", std::process::id());
    let server = FakeServer::start(|request| match request.path.as_str() {
        "/api/meta" => http_json(
            200,
            &json!({"hubName": "Tessik", "protocolVersion": "1.0.0"}),
        ),
        _ => http_json(
            200,
            &json!({
                "protocolVersion": "2.1.0",
                "recordId": "0190d8f0-0000-7000-8000-000000000003",
                "seq": 9,
                "hubName": "Tessik",
                "projects": [],
                "tasks": [],
                "drones": [],
                "sessions": [],
                "cards": [],
                "settings": valid_settings(),
                "devices": [],
                "standingDirections": []
            }),
        ),
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty());
    assert!(
        stderr.starts_with("protocol_incompatible: "),
        "unexpected stderr: {stderr}"
    );
    assert!(!stderr.contains(&marker) && !stdout.contains(&marker));
    assert_eq!(server.requests().len(), 2);
}

#[test]
fn http_upgrade_required_reports_protocol_incompatible_without_echoing_body() {
    let sandbox = Sandbox::new();
    let marker = format!("upgrade_marker_{}", std::process::id());
    let marker_for_server = marker.clone();
    let server = FakeServer::start(move |_| {
        http_json(
            426,
            &json!({
                "error": {
                    "code": "protocol_incompatible",
                    "message": format!("upgrade required {marker_for_server}"),
                    "retryable": false
                }
            }),
        )
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty());
    assert!(
        stderr.starts_with("protocol_incompatible: "),
        "unexpected stderr: {stderr}"
    );
    assert!(!stderr.contains(&marker) && !stdout.contains(&marker));
}

#[test]
fn server_error_and_malformed_responses_are_typed_without_leaking_tokens() {
    let sandbox = Sandbox::new();
    let marker = format!("malformed_marker_{}", std::process::id());
    let meta_ok = http_json(
        200,
        &json!({"hubName": "Tessik", "protocolVersion": "1.0.0"}),
    );

    let marker_for_server = marker.clone();
    let server = FakeServer::start(move |_| {
        http_json(
            500,
            &json!({
                "error": {
                    "code": "internal",
                    "message": format!("internal details {marker_for_server}"),
                    "retryable": false
                }
            }),
        )
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);
    let output = sandbox.run_status();
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert!(stderr.starts_with("hub_error: "), "stderr: {stderr}");
    assert!(!stderr.contains(&marker));
    drop(server);

    let marker_body = marker.clone();
    let server = FakeServer::start(move |_| {
        let body = format!("not json {marker_body}");
        http_bytes(200, "application/json", body.as_bytes())
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);
    let output = sandbox.run_status();
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert!(stderr.starts_with("invalid_response: "), "stderr: {stderr}");
    assert!(!stderr.contains(&marker));
    drop(server);

    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => meta_ok.clone(),
        _ => http_bytes(200, "application/json", br#"{"protocolVersion":"#),
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);
    let output = sandbox.run_status();
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert!(stderr.starts_with("invalid_response: "), "stderr: {stderr}");
    drop(server);

    let server = FakeServer::start(|_| b"this is not http\r\n\r\n".to_vec());
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);
    let output = sandbox.run_status();
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert!(stderr.starts_with("invalid_response: "), "stderr: {stderr}");
    assert!(!stderr.contains(&marker));
}

#[test]
fn chunked_snapshot_response_is_decoded() {
    let sandbox = Sandbox::new();
    let marker = format!("chunked_marker_{}", std::process::id());
    let record_id: &'static str = "0190d8f0-0000-7000-8000-000000000004";
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => http_json(
            200,
            &json!({"hubName": "Chunk Hub", "protocolVersion": "1.0.0"}),
        ),
        _ => {
            let body = serde_json::to_vec(&json!({
                "protocolVersion": "1.0.0",
                "recordId": record_id,
                "seq": 15,
                "hubName": "Chunk Hub",
                "projects": [],
                "tasks": [],
                "drones": [],
                "sessions": [],
                "cards": [],
                "settings": valid_settings(),
                "devices": [],
                "standingDirections": []
            }))
            .expect("serialize snapshot");
            let mut response = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
            for chunk in body.chunks(17) {
                response.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                response.extend_from_slice(chunk);
                response.extend_from_slice(b"\r\n");
            }
            response.extend_from_slice(b"0\r\n\r\n");
            response
        }
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        format!(
            "reachable: true\nhubName: Chunk Hub\nprotocolVersion: 1.0.0\nrecordId: {record_id}\ncursor: 15\n"
        )
    );
}

#[test]
fn oversized_http_response_body_is_rejected_without_leaking_token() {
    let sandbox = Sandbox::new();
    let marker = format!("oversized_body_marker_{}", std::process::id());
    let marker_for_server = marker.clone();
    let server = FakeServer::start(move |_| {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            RESPONSE_BODY_LIMIT_BYTES + 1,
            marker_for_server
        )
        .into_bytes()
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);
    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty(), "errors must not write stdout");
    assert!(
        stderr.starts_with("invalid_response: "),
        "unexpected stderr: {stderr}"
    );
    assert!(
        !stderr.contains(&marker) && !stdout.contains(&marker),
        "oversized body emitted token"
    );
    drop(server);

    let server = FakeServer::start(move |_| {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n",
            RESPONSE_BODY_LIMIT_BYTES + 1
        )
        .into_bytes()
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);
    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty(), "errors must not write stdout");
    assert!(
        stderr.starts_with("invalid_response: "),
        "unexpected stderr: {stderr}"
    );
    assert!(
        !stderr.contains(&marker) && !stdout.contains(&marker),
        "oversized chunked body emitted token"
    );
}

#[test]
fn oversized_http_response_headers_are_rejected_without_leaking_token() {
    let sandbox = Sandbox::new();
    let marker = format!("oversized_headers_marker_{}", std::process::id());
    let marker_for_server = marker.clone();
    let server = FakeServer::start(move |_| {
        let padding = vec![b'a'; RESPONSE_HEADER_LIMIT_BYTES];
        let mut response = b"HTTP/1.1 200 OK\r\nX-Pad: ".to_vec();
        response.extend_from_slice(&padding);
        response.extend_from_slice(
            format!("\r\nX-Marker: {marker_for_server}\r\nConnection: close\r\n\r\n").as_bytes(),
        );
        response
    });
    write_hub_json_for_home(&sandbox, &server.base_url(), &marker);
    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty(), "errors must not write stdout");
    assert!(
        stderr.starts_with("invalid_response: "),
        "unexpected stderr: {stderr}"
    );
    assert!(
        !stderr.contains(&marker) && !stdout.contains(&marker),
        "oversized headers emitted token"
    );
}

#[cfg(any(unix, windows))]
#[test]
fn default_home_is_used_when_tessik_home_unset() {
    let sandbox = Sandbox::new();
    let marker = format!("default_home_marker_{}", std::process::id());
    let record_id: &'static str = "0190d8f0-0000-7000-8000-000000000005";
    let server = FakeServer::start(move |request| match request.path.as_str() {
        "/api/meta" => http_json(
            200,
            &json!({"hubName": "Default Hub", "protocolVersion": "1.0.0"}),
        ),
        _ => http_json(
            200,
            &json!({
                "protocolVersion": "1.0.0",
                "recordId": record_id,
                "seq": 3,
                "hubName": "Default Hub",
                "projects": [],
                "tasks": [],
                "drones": [],
                "sessions": [],
                "cards": [],
                "settings": valid_settings(),
                "devices": [],
                "standingDirections": []
            }),
        ),
    });
    let base = sandbox.home().to_path_buf();
    fs::create_dir_all(&base).expect("create base dir");
    #[cfg(all(unix, not(target_os = "macos")))]
    let home_dir = base.join("tessik");
    #[cfg(target_os = "macos")]
    let home_dir = base.join("Library/Application Support/tessik");
    #[cfg(windows)]
    let home_dir = base.join("tessik");
    fs::create_dir_all(&home_dir).expect("create default tessik home");
    fs::write(
        home_dir.join("hub.json"),
        json!({"baseUrl": server.base_url(), "token": marker}).to_string(),
    )
    .expect("write default hub.json");

    let mut cmd = Command::new(CLI_BIN);
    cmd.arg("status");
    for var in [
        "TESSIK_HOME",
        "XDG_DATA_HOME",
        "LOCALAPPDATA",
        "TESSIK_HUB_NAME",
        "TESSIK_PORT",
        "TESSIK_DEV_ORIGIN",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("HOME", sandbox.fake_home());
    #[cfg(all(unix, not(target_os = "macos")))]
    cmd.env("XDG_DATA_HOME", &base);
    #[cfg(windows)]
    cmd.env("LOCALAPPDATA", &base);

    let output = cmd.output().expect("run tessik-cli status");
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        format!(
            "reachable: true\nhubName: Default Hub\nprotocolVersion: 1.0.0\nrecordId: {record_id}\ncursor: 3\n"
        )
    );

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let home_default = base.join("home-default");
        let xdg_home = home_default.join(".local/share/tessik");
        fs::create_dir_all(&xdg_home).expect("create HOME default tessik home");
        fs::write(
            xdg_home.join("hub.json"),
            json!({"baseUrl": server.base_url(), "token": marker}).to_string(),
        )
        .expect("write HOME default hub.json");
        let mut cmd = Command::new(CLI_BIN);
        cmd.arg("status");
        for var in [
            "TESSIK_HOME",
            "XDG_DATA_HOME",
            "LOCALAPPDATA",
            "TESSIK_HUB_NAME",
            "TESSIK_PORT",
            "TESSIK_DEV_ORIGIN",
        ] {
            cmd.env_remove(var);
        }
        cmd.env("HOME", &home_default);
        let output = cmd.output().expect("run tessik-cli status");
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
        assert_eq!(stdout_of(&output), stdout);
    }
}

#[test]
fn unknown_usage_exits_nonzero_with_typed_error() {
    for args in [Vec::<&str>::new(), vec!["bogus"], vec!["status", "extra"]] {
        let sandbox = Sandbox::new();
        let output = sandbox.cli().args(&args).output().expect("run tessik-cli");
        let stderr = stderr_of(&output);
        assert_eq!(output.status.code(), Some(1), "args {args:?}: {stderr}");
        assert!(
            stdout_of(&output).is_empty(),
            "usage errors must not write stdout"
        );
        assert!(
            stderr.starts_with("invalid_usage: "),
            "args {args:?}: unexpected stderr: {stderr}"
        );
    }
}

#[test]
fn missing_hub_json_reports_typed_error() {
    let sandbox = Sandbox::new();
    let hub = spawn_hub(&sandbox);
    let token = hub.token.clone();
    fs::remove_file(sandbox.home().join("hub.json")).expect("remove hub.json");
    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stdout.is_empty(), "errors must not write stdout");
    assert!(
        stderr.starts_with("hub_json_missing: "),
        "unexpected stderr: {stderr}"
    );
    assert!(!stderr.contains(&token) && !stdout.contains(&token));
    drop(hub);
}
