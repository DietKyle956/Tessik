//! Real-binary integration tests for the Hub foreground lifecycle.
//!
//! Every test spawns the compiled `tessik-hub` binary against an isolated
//! temporary `TESSIK_HOME` and talks to it over raw loopback TCP.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
#[cfg(unix)]
use nix::sys::signal::Signal;
use serde_json::{Value, json};
use tempfile::TempDir;
use tessik_contract::{ErrorCode, ErrorEnvelope, MetaResponse, PROTOCOL_VERSION};
#[cfg(unix)]
use tessik_store::Store;

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
const OWNED_DIRS: &[&str] = &[
    "sessions",
    "omp",
    "omp/sessions",
    "artifacts",
    "logs",
    "keys",
    "repos",
    "workspaces",
];
const GIT_MANAGED_ROOTS: &[&str] = &["repos", "workspaces"];
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

const CODE_ALREADY_RUNNING: &str = "already_running";
const CODE_INVALID_CONFIG: &str = "config_invalid";
const CODE_UNSAFE_PATH: &str = "unsafe_path";
const CODE_IO_ERROR: &str = "io_error";

/// Serializes real-binary tests so fixed-port selection cannot race another
/// test's ephemeral bind.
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

    #[allow(dead_code)]
    fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Command with an explicit temp `TESSIK_HOME`, no Hub env overrides, and
    /// a temp `HOME` so a bug can never touch the real user home.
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

    /// Command with `TESSIK_HOME` unset (for default-home resolution tests).
    #[cfg(target_os = "linux")]
    fn base_command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        for var in [
            "TESSIK_HOME",
            "TESSIK_HUB_NAME",
            "TESSIK_PORT",
            "TESSIK_DEV_ORIGIN",
            "XDG_DATA_HOME",
            "LOCALAPPDATA",
        ] {
            cmd.env_remove(var);
        }
        cmd.env("HOME", &self.fake_home);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd
    }
}

#[derive(Debug, Clone)]
struct HubInfo {
    base_url: String,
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

    fn is_running(&mut self) -> bool {
        self.child
            .as_mut()
            .expect("hub process already collected")
            .try_wait()
            .expect("poll hub process")
            .is_none()
    }

    fn stop(mut self, timeout: Duration) -> ProcessOutput {
        let status = {
            let child = self.child.as_mut().expect("hub process already collected");
            wait_child(child, timeout)
        };
        let stdout = {
            let child = self.child.as_mut().expect("hub process present");
            read_pipe(child.stdout.take())
        };
        let stderr = {
            let child = self.child.as_mut().expect("hub process present");
            read_pipe(child.stderr.take())
        };
        self.child = None;
        ProcessOutput {
            status,
            stdout,
            stderr,
        }
    }

    #[cfg(not(unix))]
    fn kill_and_collect(mut self, timeout: Duration) -> ProcessOutput {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
        }
        self.stop(timeout)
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

fn run_to_exit(mut cmd: Command, timeout: Duration) -> ProcessOutput {
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|err| panic!("spawn {BIN}: {err}"));
    let status = wait_child(&mut child, timeout);
    let stdout = read_pipe(child.stdout.take());
    let stderr = read_pipe(child.stderr.take());
    ProcessOutput {
        status,
        stdout,
        stderr,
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
        .ok_or_else(|| "hub.json baseUrl is not a string".to_string())?
        .to_string();
    let token = object
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| "hub.json token is not a string".to_string())?
        .to_string();
    let port_text = base_url
        .strip_prefix("http://127.0.0.1:")
        .ok_or_else(|| format!("baseUrl must be http://127.0.0.1:<port>, got {base_url}"))?;
    if port_text.is_empty() || !port_text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("baseUrl has an invalid port: {base_url}"));
    }
    let port: u16 = port_text
        .parse()
        .map_err(|_| format!("baseUrl has an invalid port: {base_url}"))?;
    if port == 0 {
        return Err("baseUrl must report the actual bound port, not 0".to_string());
    }
    Ok(HubInfo {
        base_url,
        token,
        port,
    })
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
    send_signal(&guard, Signal::SIGTERM);
    guard.stop(EXIT_TIMEOUT)
}

#[cfg(not(unix))]
fn shutdown_process(guard: HubGuard) -> ProcessOutput {
    guard.kill_and_collect(EXIT_TIMEOUT)
}

#[cfg(unix)]
fn send_signal(guard: &HubGuard, signal: Signal) {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    let pid = Pid::from_raw(guard.pid() as i32);
    kill(pid, signal).expect("send signal to hub process");
}

#[cfg(unix)]
fn assert_endpoint_dead(port: u16) {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    assert!(
        TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_err(),
        "old hub endpoint still accepts connections on port {port}"
    );
}

fn free_loopback_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

fn write_config_at(home: &Path, contents: &str) {
    fs::create_dir_all(home).unwrap_or_else(|err| panic!("create {}: {err}", home.display()));
    fs::write(home.join("config.toml"), contents).expect("write config.toml");
}

fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::Permissions::from_mode(mode);
        fs::set_permissions(path, permissions)
            .unwrap_or_else(|err| panic!("chmod {}: {err}", path.display()));
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}

fn assert_mode(path: &Path, expected: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::symlink_metadata(path)
            .unwrap_or_else(|err| panic!("metadata {}: {err}", path.display()));
        let actual = meta.permissions().mode() & 0o777;
        assert_eq!(
            actual,
            expected,
            "{} must have mode {:o}, got {:o}",
            path.display(),
            expected,
            actual
        );
    }
    #[cfg(not(unix))]
    {
        let _ = (path, expected);
    }
}

fn assert_regular_file_0600(path: &Path) {
    let meta = fs::symlink_metadata(path)
        .unwrap_or_else(|err| panic!("metadata {}: {err}", path.display()));
    assert!(
        !meta.file_type().is_symlink() && meta.is_file(),
        "{} must be a regular file",
        path.display()
    );
    assert_mode(path, 0o600);
}

fn assert_layout_modes(home: &Path) {
    assert_mode(home, 0o700);
    for &rel in OWNED_DIRS {
        let path = home.join(rel);
        let meta = fs::symlink_metadata(&path)
            .unwrap_or_else(|err| panic!("metadata {}: {err}", path.display()));
        assert!(
            !meta.file_type().is_symlink() && meta.is_dir(),
            "{} must be a real directory",
            path.display()
        );
        assert_mode(&path, 0o700);
    }
    for name in ["config.toml", "hub.json", "hub.lock"] {
        assert_regular_file_0600(&home.join(name));
    }
    assert_regular_file_0600(&home.join("hub.db"));
    for name in ["hub.db-wal", "hub.db-shm"] {
        let path = home.join(name);
        match fs::symlink_metadata(&path) {
            Ok(_) => assert_regular_file_0600(&path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => panic!("metadata {}: {err}", path.display()),
        }
    }
}

fn assert_hub_json_exact(home: &Path, info: &HubInfo) {
    let bytes = fs::read(home.join("hub.json")).expect("read hub.json");
    let value: Value = serde_json::from_slice(&bytes).expect("hub.json JSON");
    let object = value.as_object().expect("hub.json must be an object");
    assert_eq!(
        object.len(),
        2,
        "hub.json must have exactly baseUrl and token"
    );
    assert_eq!(
        object.get("baseUrl").and_then(Value::as_str),
        Some(info.base_url.as_str())
    );
    assert_eq!(
        object.get("token").and_then(Value::as_str),
        Some(info.token.as_str())
    );
    let leftovers: Vec<String> = fs::read_dir(home)
        .expect("list home")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".hub.json.tmp-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "atomic hub.json temp files left behind: {leftovers:?}"
    );
}

fn assert_valid_token(token: &str) {
    assert_eq!(
        token.len(),
        43,
        "token must be 43 base64url chars: {token:?}"
    );
    assert!(
        token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "token contains non-base64url characters: {token:?}"
    );
    assert!(
        !token.contains('='),
        "token must be unpadded base64url: {token:?}"
    );
    let decoded = URL_SAFE_NO_PAD
        .decode(token)
        .unwrap_or_else(|err| panic!("token {token:?} is not base64url: {err}"));
    assert_eq!(decoded.len(), 32, "token must decode to 32 bytes");
    assert_eq!(URL_SAFE_NO_PAD.encode(&decoded), token);
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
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

    fn assert_no_cors(&self) {
        for (name, value) in &self.headers {
            assert!(
                !name.to_ascii_lowercase().starts_with("access-control-"),
                "unexpected CORS header {name}: {value}"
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

fn http_request(method: &str, port: u16, host_header: Option<&str>, path: &str) -> HttpResponse {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, HTTP_TIMEOUT)
        .unwrap_or_else(|err| panic!("connect 127.0.0.1:{port}: {err}"));
    stream
        .set_read_timeout(Some(HTTP_TIMEOUT))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(HTTP_TIMEOUT))
        .expect("set write timeout");

    let mut request = format!("{method} {path} HTTP/1.1\r\n");
    if let Some(host) = host_header {
        request.push_str(&format!("Host: {host}\r\n"));
    }
    if method != "GET" {
        request.push_str("Content-Length: 0\r\n");
    }
    request.push_str("Connection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .unwrap_or_else(|err| panic!("write request: {err}"));
    stream.flush().expect("flush request");

    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    loop {
        let mut line = Vec::new();
        let read = reader
            .read_until(b'\n', &mut line)
            .unwrap_or_else(|err| panic!("read response headers: {err}"));
        assert!(read > 0, "connection closed before response headers");
        head.extend_from_slice(&line);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
        assert!(head.len() < 64 * 1024, "response headers too large");
    }

    let head_text = String::from_utf8(head).expect("response headers utf8");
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

    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .unwrap_or_else(|| panic!("malformed response header {line:?}"));
        headers.push((name.trim().to_string(), value.trim().to_string()));
    }

    let chunked = headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("transfer-encoding")
            && value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
    });
    let content_length = headers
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
        headers,
        body,
    }
}

fn http_get(port: u16, host_header: Option<&str>, path: &str) -> HttpResponse {
    http_request("GET", port, host_header, path)
}

fn host_for(port: u16) -> String {
    format!("127.0.0.1:{port}")
}

fn get_meta(info: &HubInfo) -> HttpResponse {
    http_get(info.port, Some(&host_for(info.port)), "/api/meta")
}

fn assert_meta_ok(response: &HttpResponse, expected_hub_name: &str, token: &str) {
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/meta, body: {}",
        response.body_text()
    );
    let value = response.json();
    assert_eq!(
        value,
        json!({
            "hubName": expected_hub_name,
            "protocolVersion": PROTOCOL_VERSION
        }),
        "unexpected /api/meta body: {}",
        response.body_text()
    );
    let parsed: MetaResponse =
        serde_json::from_slice(&response.body).expect("MetaResponse contract decode");
    assert_eq!(
        parsed,
        MetaResponse {
            hub_name: expected_hub_name.to_string(),
            protocol_version: PROTOCOL_VERSION.to_string(),
        }
    );
    response.assert_no_cors();
    response.assert_no_secret(token);
}

fn assert_forbidden_response(response: &HttpResponse, token: &str) -> Vec<u8> {
    assert_eq!(
        response.status,
        403,
        "expected 403, body: {}",
        response.body_text()
    );
    let value = response.json();
    assert_eq!(
        value["error"]["code"],
        json!("forbidden"),
        "unexpected forbidden envelope: {}",
        response.body_text()
    );
    assert_eq!(
        value["error"]["message"],
        json!("invalid host"),
        "unexpected forbidden envelope: {}",
        response.body_text()
    );
    assert_eq!(
        value["error"]["retryable"],
        json!(false),
        "unexpected forbidden envelope: {}",
        response.body_text()
    );
    let request_id = value["error"]["requestId"]
        .as_str()
        .unwrap_or_else(|| panic!("missing requestId: {}", response.body_text()));
    assert!(!request_id.is_empty(), "requestId must be non-empty");
    let envelope: ErrorEnvelope =
        serde_json::from_slice(&response.body).expect("ErrorEnvelope contract decode");
    assert_eq!(envelope.error.code, ErrorCode::Forbidden);
    assert_eq!(envelope.error.message, "invalid host");
    assert_eq!(envelope.error.request_id.as_deref(), Some(request_id));
    assert!(!envelope.error.retryable);
    response.assert_no_cors();
    response.assert_no_secret(token);
    // Normalize away the per-request correlation id so envelope shape checks
    // remain uniform across requests.
    serde_json::to_vec(&json!({
        "error": {
            "code": "forbidden",
            "message": "invalid host",
            "retryable": false
        }
    }))
    .expect("encode normalized envelope")
}

fn assert_failure(
    cmd: Command,
    home: &Path,
    expected_exit: i32,
    expected_code: &str,
    forbidden: &[&str],
) -> ProcessOutput {
    let output = run_to_exit(cmd, EXIT_TIMEOUT);
    let stderr = output.stderr_str();
    let stdout = output.stdout_str();
    assert_eq!(
        output.status.code(),
        Some(expected_exit),
        "expected exit code {expected_exit}, got {:?}\nstderr: {stderr}\nstdout: {stdout}",
        output.status.code()
    );
    assert!(
        stderr.contains(expected_code),
        "stderr must contain `{expected_code}`\nstderr: {stderr}\nstdout: {stdout}"
    );
    assert!(
        !home.join("hub.json").exists(),
        "hub.json must not exist after failed startup\nstderr: {stderr}"
    );
    for &secret in forbidden {
        assert!(
            !stderr.contains(secret),
            "stderr leaked secret value {secret:?}: {stderr}"
        );
        assert!(
            !stdout.contains(secret),
            "stdout leaked secret value {secret:?}: {stdout}"
        );
    }
    output
}

#[derive(Debug, PartialEq, Eq)]
enum SnapshotEntry {
    Dir,
    File(Vec<u8>),
    Symlink(PathBuf),
    Other,
}

fn snapshot_tree(root: &Path) -> Vec<(PathBuf, SnapshotEntry)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(PathBuf, SnapshotEntry)>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap_or_else(|err| panic!("read_dir {}: {err}", dir.display()))
            .map(|entry| entry.unwrap_or_else(|err| panic!("dir entry: {err}")))
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let rel = path
                .strip_prefix(base)
                .expect("entry inside snapshot root")
                .to_path_buf();
            let meta = fs::symlink_metadata(&path)
                .unwrap_or_else(|err| panic!("metadata {}: {err}", path.display()));
            let file_type = meta.file_type();
            if file_type.is_symlink() {
                let target = fs::read_link(&path).expect("read symlink target");
                out.push((rel, SnapshotEntry::Symlink(target)));
            } else if file_type.is_dir() {
                let is_git_managed_root = dir == base
                    && path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| GIT_MANAGED_ROOTS.contains(&name));
                out.push((rel, SnapshotEntry::Dir));
                if !is_git_managed_root {
                    walk(base, &path, out);
                }
            } else if file_type.is_file() {
                let bytes = fs::read(&path).expect("read snapshot file");
                out.push((rel, SnapshotEntry::File(bytes)));
            } else {
                out.push((rel, SnapshotEntry::Other));
            }
        }
    }

    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn fresh_home_prepares_layout_modes_config_and_hub_json() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    assert!(
        !sandbox.home.exists(),
        "fresh sandbox home must not exist yet"
    );

    let ignored_xdg = sandbox.root().join("ignored-xdg");
    let mut cmd = sandbox.command();
    cmd.env("XDG_DATA_HOME", &ignored_xdg);
    let (guard, info) = spawn_hub(cmd, &sandbox.home);

    assert!(
        !ignored_xdg.exists(),
        "non-empty TESSIK_HOME must override the XDG_DATA_HOME default"
    );
    assert_eq!(info.base_url, format!("http://127.0.0.1:{}", info.port));
    assert!(!info.base_url.contains(&info.token));
    assert_hub_json_exact(&sandbox.home, &info);
    assert_layout_modes(&sandbox.home);
    assert_valid_token(&info.token);

    let config_text =
        fs::read_to_string(sandbox.home.join("config.toml")).expect("read config.toml");
    assert!(
        !config_text.contains(&info.token),
        "config.toml must never contain the bootstrap token"
    );
    let config: toml::Value = toml::from_str(&config_text)
        .unwrap_or_else(|err| panic!("config.toml must be valid TOML: {err}\n{config_text}"));
    let table = config.as_table().expect("config.toml top-level table");
    assert_eq!(
        table.get("hub_name").and_then(toml::Value::as_str),
        Some("Tessik")
    );
    assert_eq!(table.get("port").and_then(toml::Value::as_integer), Some(0));
    assert!(
        table.get("dev_origin").is_none(),
        "default config should not set dev_origin"
    );

    let meta = get_meta(&info);
    assert_meta_ok(&meta, "Tessik", &info.token);

    drop(guard);
}

#[test]
fn enforces_existing_home_dirs_and_file_modes() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    fs::create_dir_all(home).expect("create home");
    set_mode(home, 0o755);
    for &rel in OWNED_DIRS {
        let path = home.join(rel);
        fs::create_dir_all(&path).expect("create owned dir");
        set_mode(&path, 0o755);
    }

    let original_config = "hub_name = \"ExistingHub\"\nport = 0\n";
    let config_path = home.join("config.toml");
    fs::write(&config_path, original_config).expect("write existing config");
    set_mode(&config_path, 0o644);

    let lock_path = home.join("hub.lock");
    let original_lock = b"pre-existing-lock-content";
    fs::write(&lock_path, original_lock).expect("write existing lock");
    set_mode(&lock_path, 0o644);

    let stale_hub_path = home.join("hub.json");
    fs::write(
        &stale_hub_path,
        r#"{"baseUrl":"http://127.0.0.1:1","token":"stale"}"#,
    )
    .expect("write stale hub.json");
    set_mode(&stale_hub_path, 0o644);

    let (guard, info) = spawn_hub(sandbox.command(), home);

    assert_layout_modes(home);
    assert_eq!(
        fs::read_to_string(&config_path).expect("read config"),
        original_config,
        "existing config.toml contents must not be rewritten"
    );
    assert_eq!(
        fs::read(&lock_path).expect("read lock").as_slice(),
        original_lock.as_slice(),
        "hub.lock must be opened without truncation"
    );
    assert_ne!(info.token, "stale");
    assert_valid_token(&info.token);
    assert_hub_json_exact(home, &info);
    assert_meta_ok(&get_meta(&info), "ExistingHub", &info.token);

    drop(guard);
}

#[test]
fn meta_endpoint_is_unauthenticated_host_checked_and_leak_free() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let ok = get_meta(&info);
    assert_meta_ok(&ok, "Tessik", &info.token);

    let wrong_hosts: Vec<Option<String>> = vec![
        None,
        Some(format!("localhost:{}", info.port)),
        Some("127.0.0.1:1".to_string()),
        Some("127.0.0.1".to_string()),
        Some(format!("127.0.0.1:{}0", info.port)),
        Some(format!("evil.example:{}", info.port)),
    ];

    let mut baseline: Option<Vec<u8>> = None;
    for host in wrong_hosts {
        let response = http_get(info.port, host.as_deref(), "/api/meta");
        let body = assert_forbidden_response(&response, &info.token);
        if let Some(previous) = &baseline {
            assert_eq!(
                &body, previous,
                "forbidden envelope must be uniform for Host {host:?}"
            );
        } else {
            baseline = Some(body);
        }
    }

    let unknown_path = http_get(
        info.port,
        Some(&format!("localhost:{}", info.port)),
        "/api/not-a-route",
    );
    let unknown_body = assert_forbidden_response(&unknown_path, &info.token);
    assert_eq!(
        baseline.as_ref(),
        Some(&unknown_body),
        "Host enforcement must run for unknown paths too"
    );

    let after = get_meta(&info);
    assert_meta_ok(&after, "Tessik", &info.token);

    drop(guard);
}

#[test]
fn meta_wrong_method_returns_uniform_invalid_command_envelope() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let host = host_for(info.port);

    let mut baseline: Option<Value> = None;
    for method in ["POST", "PUT", "DELETE", "PATCH"] {
        let response = http_request(method, info.port, Some(&host), "/api/meta");
        assert_eq!(
            response.status,
            400,
            "{method} /api/meta must return 400, body: {}",
            response.body_text()
        );
        let value = response.json();
        assert_eq!(
            value["error"]["code"],
            json!("invalid_command"),
            "unexpected wrong-method envelope for {method}: {}",
            response.body_text()
        );
        assert_eq!(
            value["error"]["message"],
            json!("method not allowed"),
            "unexpected wrong-method envelope for {method}: {}",
            response.body_text()
        );
        assert_eq!(
            value["error"]["retryable"],
            json!(false),
            "unexpected wrong-method envelope for {method}: {}",
            response.body_text()
        );
        let request_id = value["error"]["requestId"]
            .as_str()
            .unwrap_or_else(|| panic!("missing requestId: {}", response.body_text()));
        assert!(!request_id.is_empty(), "requestId must be non-empty");
        let envelope: ErrorEnvelope =
            serde_json::from_slice(&response.body).expect("ErrorEnvelope contract decode");
        assert_eq!(envelope.error.code, ErrorCode::InvalidCommand);
        assert_eq!(envelope.error.message, "method not allowed");
        assert_eq!(envelope.error.request_id.as_deref(), Some(request_id));
        assert!(!envelope.error.retryable);
        response.assert_no_cors();
        response.assert_no_secret(&info.token);

        let normalized = json!({
            "error": {
                "code": "invalid_command",
                "message": "method not allowed",
                "retryable": false
            }
        });
        if let Some(previous) = &baseline {
            assert_eq!(
                &normalized, previous,
                "wrong-method envelope must be uniform for {method}"
            );
        } else {
            baseline = Some(normalized);
        }
    }

    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);
    drop(guard);
}

#[test]
fn token_is_base64url_rotates_and_never_leaks() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, first) = spawn_hub(sandbox.command(), &sandbox.home);

    assert_valid_token(&first.token);
    assert_eq!(first.base_url, format!("http://127.0.0.1:{}", first.port));
    assert!(!first.base_url.contains(&first.token));
    assert_hub_json_exact(&sandbox.home, &first);
    let first_config = fs::read_to_string(sandbox.home.join("config.toml")).expect("read config");
    assert!(!first_config.contains(&first.token));
    assert_meta_ok(&get_meta(&first), "Tessik", &first.token);

    let output = shutdown_process(guard);
    let stdout = output.stdout_str();
    let stderr = output.stderr_str();
    assert!(
        !stdout.contains(&first.token) && !stderr.contains(&first.token),
        "bootstrap token must never be logged\nstdout: {stdout}\nstderr: {stderr}"
    );

    let (guard, second) = spawn_hub(sandbox.command(), &sandbox.home);
    assert_valid_token(&second.token);
    assert_ne!(
        second.token, first.token,
        "bootstrap token must rotate on every start"
    );
    assert!(!second.base_url.contains(&second.token));
    assert_hub_json_exact(&sandbox.home, &second);
    let second_config = fs::read_to_string(sandbox.home.join("config.toml")).expect("read config");
    assert_eq!(
        second_config, first_config,
        "restart must not rewrite config.toml"
    );
    assert!(!second_config.contains(&second.token));
    assert!(!second_config.contains(&first.token));
    assert_meta_ok(&get_meta(&second), "Tessik", &second.token);

    let output = shutdown_process(guard);
    let stdout = output.stdout_str();
    let stderr = output.stderr_str();
    assert!(
        !stdout.contains(&second.token) && !stderr.contains(&second.token),
        "bootstrap token must never be logged\nstdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn second_launch_is_already_running_and_leaves_home_untouched() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let (mut first_guard, info) = spawn_hub(sandbox.command(), home);
    assert_hub_json_exact(home, &info);
    let hub_json_before = fs::read(home.join("hub.json")).expect("read live hub.json");
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);

    let hub_db = home.join("hub.db");
    if !hub_db.exists() {
        fs::write(&hub_db, b"hub-db-sentinel").expect("create hub.db sentinel");
    }
    let log_sentinel = home.join("logs").join("sentinel.log");
    fs::write(&log_sentinel, b"logs-sentinel").expect("create logs sentinel");

    let before = snapshot_tree(home);

    let output = run_to_exit(sandbox.command(), EXIT_TIMEOUT);
    let stderr = output.stderr_str();
    let stdout = output.stdout_str();
    assert_eq!(
        output.status.code(),
        Some(2),
        "already-running must exit 2\nstderr: {stderr}\nstdout: {stdout}"
    );
    assert!(
        stderr.contains(CODE_ALREADY_RUNNING),
        "stderr must contain `{CODE_ALREADY_RUNNING}`\nstderr: {stderr}\nstdout: {stdout}"
    );
    assert!(
        !stderr.contains(&info.token) && !stdout.contains(&info.token),
        "already-running refusal must not leak the running token"
    );

    let after = snapshot_tree(home);
    assert_eq!(
        before, after,
        "already-running refusal must not modify hub.db, hub.json, logs, config, or other home contents"
    );
    let hub_json_after =
        fs::read(home.join("hub.json")).expect("read live hub.json after refused launch");
    assert_eq!(
        hub_json_before, hub_json_after,
        "already-running refusal must leave the live hub's hub.json bytes untouched"
    );

    assert!(
        first_guard.is_running(),
        "first hub must still be running after refused second launch"
    );
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);

    drop(first_guard);
}

#[cfg(unix)]
fn graceful_shutdown_case(signal: Signal) {
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);

    send_signal(&guard, signal);
    let output = guard.stop(EXIT_TIMEOUT);
    let stdout = output.stdout_str();
    let stderr = output.stderr_str();
    assert_eq!(
        output.status.code(),
        Some(0),
        "graceful shutdown must exit 0\nstderr: {stderr}\nstdout: {stdout}"
    );
    assert!(
        !stdout.contains(&info.token) && !stderr.contains(&info.token),
        "shutdown logs must not contain the token"
    );
    assert!(
        !home.join("hub.json").exists(),
        "hub.json must be removed on graceful shutdown"
    );
    assert_endpoint_dead(info.port);

    let (restart_guard, restart_info) = spawn_hub(sandbox.command(), home);
    assert_valid_token(&restart_info.token);
    assert_ne!(
        restart_info.token, info.token,
        "token must rotate after graceful restart"
    );
    assert_meta_ok(&get_meta(&restart_info), "Tessik", &restart_info.token);

    send_signal(&restart_guard, Signal::SIGTERM);
    let restart_output = restart_guard.stop(EXIT_TIMEOUT);
    assert_eq!(
        restart_output.status.code(),
        Some(0),
        "second graceful shutdown must exit 0\nstderr: {}",
        restart_output.stderr_str()
    );
    assert!(
        !home.join("hub.json").exists(),
        "hub.json must be removed again on shutdown"
    );
}

#[cfg(unix)]
#[test]
fn sigterm_gracefully_stops_removes_hub_json_releases_lock_and_kills_endpoint() {
    let _serial = serial();
    graceful_shutdown_case(Signal::SIGTERM);
}

#[cfg(unix)]
#[test]
fn sigint_gracefully_stops_removes_hub_json_releases_lock_and_kills_endpoint() {
    let _serial = serial();
    graceful_shutdown_case(Signal::SIGINT);
}

#[cfg(unix)]
#[test]
fn clean_shutdown_sets_store_clean_marker() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_layout_modes(home);
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);

    send_signal(&guard, Signal::SIGTERM);
    let output = guard.stop(EXIT_TIMEOUT);
    assert_eq!(
        output.status.code(),
        Some(0),
        "clean shutdown must exit 0\nstderr: {}",
        output.stderr_str()
    );
    assert!(!home.join("hub.json").exists());
    assert_regular_file_0600(&home.join("hub.db"));

    let store = Store::open(&home.join("hub.db")).expect("reopen store after clean shutdown");
    assert!(
        store.prior_clean_shutdown(),
        "clean shutdown must leave the clean-shutdown marker set"
    );
    store.close_clean().expect("close store cleanly");
}

#[cfg(unix)]
#[test]
fn sigkill_leaves_store_clean_marker_clear_and_modes_enforced() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);
    assert_layout_modes(home);

    send_signal(&guard, Signal::SIGKILL);
    let output = guard.stop(EXIT_TIMEOUT);
    assert!(
        !output.status.success(),
        "SIGKILL must not exit successfully\nstderr: {}",
        output.stderr_str()
    );

    let store = Store::open(&home.join("hub.db")).expect("reopen store after unclean shutdown");
    assert!(
        !store.prior_clean_shutdown(),
        "unclean shutdown must leave the clean-shutdown marker clear"
    );
    store.close_clean().expect("close store cleanly");
}

#[cfg(unix)]
#[test]
fn startup_repairs_existing_hub_db_and_sidecar_modes() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);

    send_signal(&guard, Signal::SIGKILL);
    let output = guard.stop(EXIT_TIMEOUT);
    assert!(!output.status.success());

    set_mode(&home.join("hub.db"), 0o644);
    for name in ["hub.db-wal", "hub.db-shm"] {
        let path = home.join(name);
        if path.exists() {
            set_mode(&path, 0o644);
        }
    }

    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_layout_modes(home);
    assert_regular_file_0600(&home.join("hub.db"));
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);
    drop(guard);
}

#[test]
fn config_layers_defaults_file_then_env_overrides() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;

    let file_port = free_loopback_port();
    let mut env_port = free_loopback_port();
    while env_port == file_port {
        env_port = free_loopback_port();
    }

    let config_contents = format!(
        "hub_name = \"FileHub\"\nport = {file_port}\ndev_origin = \"https://app.example.test:8443\"\n"
    );
    write_config_at(home, &config_contents);

    let (guard, file_info) = spawn_hub(sandbox.command(), home);
    assert_eq!(file_info.port, file_port);
    assert_eq!(file_info.base_url, format!("http://127.0.0.1:{file_port}"));
    assert_meta_ok(&get_meta(&file_info), "FileHub", &file_info.token);
    assert_eq!(
        fs::read_to_string(home.join("config.toml")).expect("read config"),
        config_contents
    );
    assert_mode(&home.join("config.toml"), 0o600);
    drop(guard);

    let mut cmd = sandbox.command();
    cmd.env("TESSIK_HUB_NAME", "EnvHub");
    cmd.env("TESSIK_PORT", env_port.to_string());
    cmd.env("TESSIK_DEV_ORIGIN", "http://localhost:3000");
    let (guard, env_info) = spawn_hub(cmd, home);
    assert_eq!(
        env_info.port, env_port,
        "TESSIK_PORT must override config.toml port"
    );
    assert_eq!(env_info.base_url, format!("http://127.0.0.1:{env_port}"));
    assert_meta_ok(&get_meta(&env_info), "EnvHub", &env_info.token);
    assert_eq!(
        fs::read_to_string(home.join("config.toml")).expect("read config"),
        config_contents,
        "env overrides must not rewrite config.toml"
    );
    drop(guard);
}

#[test]
fn valid_exact_dev_origins_are_accepted() {
    let _serial = serial();
    for origin in [
        "http://localhost:3000",
        "https://example.com",
        "http://127.0.0.1:8080",
        "http://[::1]:3000",
    ] {
        let sandbox = Sandbox::new();
        write_config_at(
            &sandbox.home,
            &format!("hub_name = \"OriginHub\"\ndev_origin = \"{origin}\"\n"),
        );
        let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
        assert_meta_ok(&get_meta(&info), "OriginHub", &info.token);
        drop(guard);
    }
}

#[test]
fn invalid_config_files_are_refused_without_leaking_secrets_or_writing_hub_json() {
    let _serial = serial();
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "unknown secret field",
            "hub_name = \"Tessik\"\napi_key = \"SECRET-ALPHA-123\"\n",
            &["SECRET-ALPHA-123"],
        ),
        (
            "unknown nested table",
            "[secrets]\ntoken = \"SECRET-BETA-456\"\n",
            &["SECRET-BETA-456"],
        ),
        ("empty hub name", "hub_name = \"\"\n", &[]),
        ("whitespace hub name", "hub_name = \"   \"\n", &[]),
        ("port out of range", "port = 70000\n", &[]),
        ("negative port", "port = -1\n", &[]),
        ("port wrong type", "port = \"8080\"\n", &[]),
        (
            "dev origin trailing slash",
            "dev_origin = \"https://example.com/\"\n",
            &[],
        ),
        (
            "dev origin path",
            "dev_origin = \"https://example.com/app\"\n",
            &[],
        ),
        (
            "dev origin query",
            "dev_origin = \"https://example.com?x=1\"\n",
            &[],
        ),
        (
            "dev origin fragment",
            "dev_origin = \"https://example.com#frag\"\n",
            &[],
        ),
        (
            "dev origin wildcard",
            "dev_origin = \"https://*.example.com\"\n",
            &[],
        ),
        (
            "dev origin userinfo secret",
            "dev_origin = \"https://user:SECRET-ORIGIN-789@example.com\"\n",
            &["SECRET-ORIGIN-789"],
        ),
        (
            "malformed TOML",
            "hub_name = [\n",
            &["SECRET-NEVER-PRESENT"],
        ),
    ];

    for &(label, contents, forbidden) in cases {
        let sandbox = Sandbox::new();
        let home = &sandbox.home;
        write_config_at(home, contents);
        let original = fs::read(home.join("config.toml")).expect("read config");
        assert_failure(sandbox.command(), home, 1, CODE_INVALID_CONFIG, forbidden);
        assert_eq!(
            fs::read(home.join("config.toml")).expect("read config after failure"),
            original,
            "failed config validation must not rewrite config.toml ({label})"
        );
    }
}

#[test]
fn invalid_env_overrides_are_refused_without_leaking_secrets() {
    let _serial = serial();
    let cases: &[(&str, &str, &[&str])] = &[
        ("TESSIK_HUB_NAME", "", &[]),
        ("TESSIK_HUB_NAME", "   ", &[]),
        ("TESSIK_PORT", "not-a-port", &[]),
        ("TESSIK_PORT", "70000", &[]),
        ("TESSIK_PORT", "-1", &[]),
        ("TESSIK_DEV_ORIGIN", "https://example.com/", &[]),
        ("TESSIK_DEV_ORIGIN", "*", &[]),
        (
            "TESSIK_DEV_ORIGIN",
            "https://user:SECRET-ENV-789@example.com",
            &["SECRET-ENV-789"],
        ),
    ];

    for &(key, value, forbidden) in cases {
        let sandbox = Sandbox::new();
        let mut cmd = sandbox.command();
        cmd.env(key, value);
        assert_failure(cmd, &sandbox.home, 1, CODE_INVALID_CONFIG, forbidden);
    }
}

#[test]
fn bind_in_use_fails_typed_without_hub_json_and_releases_lock() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let blocker = TcpListener::bind(("127.0.0.1", 0)).expect("bind blocker");
    let port = blocker.local_addr().expect("blocker addr").port();
    write_config_at(home, &format!("hub_name = \"Tessik\"\nport = {port}\n"));

    assert_failure(sandbox.command(), home, 1, CODE_IO_ERROR, &[]);
    drop(blocker);

    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_eq!(
        info.port, port,
        "restart after released bind port must bind the configured port"
    );
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);
    drop(guard);
}

#[test]
fn stale_hub_json_is_removed_when_invalid_config_fails_after_lock() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    write_config_at(home, "hub_name = \"\"\n");
    fs::write(
        home.join("hub.json"),
        r#"{"baseUrl":"http://127.0.0.1:1","token":"stale-config-token"}"#,
    )
    .expect("write stale hub.json");

    assert_failure(
        sandbox.command(),
        home,
        1,
        CODE_INVALID_CONFIG,
        &["stale-config-token"],
    );
    assert_eq!(
        fs::read_to_string(home.join("config.toml")).expect("read config after failure"),
        "hub_name = \"\"\n",
        "failed startup must not rewrite invalid config.toml"
    );

    // Lock must be released so a subsequent valid startup succeeds.
    write_config_at(home, "hub_name = \"Tessik\"\nport = 0\n");
    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_valid_token(&info.token);
    assert_hub_json_exact(home, &info);
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);
    drop(guard);
}

#[test]
fn stale_hub_json_is_removed_when_bind_fails_after_lock() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let blocker = TcpListener::bind(("127.0.0.1", 0)).expect("bind blocker");
    let port = blocker.local_addr().expect("blocker addr").port();
    write_config_at(home, &format!("hub_name = \"Tessik\"\nport = {port}\n"));
    fs::write(
        home.join("hub.json"),
        r#"{"baseUrl":"http://127.0.0.1:1","token":"stale-bind-token"}"#,
    )
    .expect("write stale hub.json");

    assert_failure(
        sandbox.command(),
        home,
        1,
        CODE_IO_ERROR,
        &["stale-bind-token"],
    );
    assert!(
        home.join("config.toml").is_file(),
        "bind failure must leave config.toml in place"
    );
    drop(blocker);

    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_eq!(
        info.port, port,
        "restart after failed bind must bind the configured port"
    );
    assert_hub_json_exact(home, &info);
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);
    drop(guard);
}

#[test]
fn refuses_non_directory_home_and_managed_non_file_paths() {
    let _serial = serial();
    // TESSIK_HOME points at a regular file.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    fs::write(home, b"not-a-directory").expect("write home file");
    assert_failure(sandbox.command(), home, 1, CODE_UNSAFE_PATH, &[]);
    assert_eq!(
        fs::read(home).expect("read home file").as_slice(),
        b"not-a-directory".as_slice(),
        "refused home file must not be modified"
    );

    // An owned directory path is a regular file.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    fs::create_dir_all(home).expect("create home");
    let sessions = home.join("sessions");
    fs::write(&sessions, b"not-a-dir").expect("write sessions file");
    assert_failure(sandbox.command(), home, 1, CODE_UNSAFE_PATH, &[]);
    assert_eq!(
        fs::read(&sessions).expect("read sessions file").as_slice(),
        b"not-a-dir".as_slice()
    );

    // config.toml is a directory instead of a regular file.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    fs::create_dir_all(home.join("config.toml")).expect("create config.toml dir");
    assert_failure(sandbox.command(), home, 1, CODE_UNSAFE_PATH, &[]);
    assert!(home.join("config.toml").is_dir());

    // hub.lock is a directory instead of a regular file.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    fs::create_dir_all(home.join("hub.lock")).expect("create hub.lock dir");
    assert_failure(sandbox.command(), home, 1, CODE_UNSAFE_PATH, &[]);
    assert!(home.join("hub.lock").is_dir());
    assert!(
        !home.join("config.toml").exists(),
        "failure at hub.lock must happen before config preparation"
    );

    // hub.json is a directory instead of a regular file.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let hub_json_dir = home.join("hub.json");
    fs::create_dir_all(&hub_json_dir).expect("create hub.json dir");
    let output = run_to_exit(sandbox.command(), EXIT_TIMEOUT);
    let stderr = output.stderr_str();
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains(CODE_UNSAFE_PATH), "stderr: {stderr}");
    assert!(
        hub_json_dir.is_dir(),
        "hub.json directory must remain untouched"
    );

    // hub.db is a directory instead of a regular file.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let hub_db_dir = home.join("hub.db");
    fs::create_dir_all(&hub_db_dir).expect("create hub.db dir");
    assert_failure(sandbox.command(), home, 1, CODE_UNSAFE_PATH, &[]);
    assert!(
        hub_db_dir.is_dir(),
        "hub.db directory must remain untouched"
    );
}

#[cfg(unix)]
#[test]
fn refuses_symlink_home_and_managed_paths() {
    let _serial = serial();
    use std::os::unix::fs::symlink;

    // TESSIK_HOME is a symlink to a real directory.
    let sandbox = Sandbox::new();
    let target = sandbox.root().join("real-home");
    fs::create_dir_all(&target).expect("create real home");
    fs::write(target.join("sentinel"), b"keep").expect("write sentinel");
    symlink(&target, &sandbox.home).expect("symlink home");
    assert_failure(sandbox.command(), &sandbox.home, 1, CODE_UNSAFE_PATH, &[]);
    assert_eq!(
        fs::read(target.join("sentinel"))
            .expect("read sentinel")
            .as_slice(),
        b"keep".as_slice()
    );
    assert_eq!(
        fs::read_dir(&target).expect("list target").count(),
        1,
        "symlink home refusal must not touch the target directory"
    );
    assert!(
        fs::symlink_metadata(&sandbox.home)
            .expect("home symlink metadata")
            .file_type()
            .is_symlink()
    );

    // An owned directory is a symlink to an outside directory.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    fs::create_dir_all(home).expect("create home");
    let outside_logs = sandbox.root().join("outside-logs");
    fs::create_dir_all(&outside_logs).expect("create outside logs");
    fs::write(outside_logs.join("sentinel"), b"keep").expect("write sentinel");
    symlink(&outside_logs, home.join("logs")).expect("symlink logs");
    assert_failure(sandbox.command(), home, 1, CODE_UNSAFE_PATH, &[]);
    assert_eq!(
        fs::read(outside_logs.join("sentinel"))
            .expect("read sentinel")
            .as_slice(),
        b"keep".as_slice()
    );
    assert_eq!(
        fs::read_dir(&outside_logs)
            .expect("list outside logs")
            .count(),
        1,
        "managed dir symlink refusal must not touch the target directory"
    );
    assert!(
        fs::symlink_metadata(home.join("logs"))
            .expect("logs symlink metadata")
            .file_type()
            .is_symlink()
    );

    // config.toml is a symlink to an outside file.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    fs::create_dir_all(home).expect("create home");
    let outside_config = sandbox.root().join("outside-config.toml");
    fs::write(&outside_config, "hub_name = \"Outside\"\n").expect("write outside config");
    symlink(&outside_config, home.join("config.toml")).expect("symlink config");
    assert_failure(sandbox.command(), home, 1, CODE_UNSAFE_PATH, &[]);
    assert_eq!(
        fs::read_to_string(&outside_config).expect("read outside config"),
        "hub_name = \"Outside\"\n"
    );
    assert!(
        fs::symlink_metadata(home.join("config.toml"))
            .expect("config symlink metadata")
            .file_type()
            .is_symlink()
    );

    // hub.lock is a symlink to an outside file.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    fs::create_dir_all(home).expect("create home");
    let outside_lock = sandbox.root().join("outside-lock");
    fs::write(&outside_lock, b"keep-lock").expect("write outside lock");
    symlink(&outside_lock, home.join("hub.lock")).expect("symlink lock");
    assert_failure(sandbox.command(), home, 1, CODE_UNSAFE_PATH, &[]);
    assert_eq!(
        fs::read(&outside_lock)
            .expect("read outside lock")
            .as_slice(),
        b"keep-lock".as_slice()
    );
    assert!(
        !home.join("config.toml").exists(),
        "failure at hub.lock must happen before config preparation"
    );
    assert!(
        fs::symlink_metadata(home.join("hub.lock"))
            .expect("lock symlink metadata")
            .file_type()
            .is_symlink()
    );

    // hub.json is a symlink to an outside file.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    fs::create_dir_all(home).expect("create home");
    let outside_hub = sandbox.root().join("outside-hub.json");
    fs::write(&outside_hub, b"keep-hub-json").expect("write outside hub.json");
    symlink(&outside_hub, home.join("hub.json")).expect("symlink hub.json");
    let output = run_to_exit(sandbox.command(), EXIT_TIMEOUT);
    let stderr = output.stderr_str();
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains(CODE_UNSAFE_PATH), "stderr: {stderr}");
    assert_eq!(
        fs::read(&outside_hub)
            .expect("read outside hub.json")
            .as_slice(),
        b"keep-hub-json".as_slice(),
        "hub.json symlink target must not be modified"
    );
    assert!(
        fs::symlink_metadata(home.join("hub.json"))
            .expect("hub.json symlink metadata")
            .file_type()
            .is_symlink()
    );

    // hub.db is a symlink to an outside file.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    fs::create_dir_all(home).expect("create home");
    let outside_db = sandbox.root().join("outside-hub.db");
    fs::write(&outside_db, b"keep-hub-db").expect("write outside hub.db");
    symlink(&outside_db, home.join("hub.db")).expect("symlink hub.db");
    assert_failure(sandbox.command(), home, 1, CODE_UNSAFE_PATH, &[]);
    assert_eq!(
        fs::read(&outside_db)
            .expect("read outside hub.db")
            .as_slice(),
        b"keep-hub-db".as_slice(),
        "hub.db symlink target must not be modified"
    );
    assert!(
        fs::symlink_metadata(home.join("hub.db"))
            .expect("hub.db symlink metadata")
            .file_type()
            .is_symlink()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_default_home_uses_xdg_data_home_else_home_local_share() {
    let _serial = serial();
    // Non-empty XDG_DATA_HOME wins when TESSIK_HOME is unset.
    let sandbox = Sandbox::new();
    let xdg = sandbox.root().join("xdg-data");
    let expected = xdg.join("tessik");
    let mut cmd = sandbox.base_command();
    cmd.env("XDG_DATA_HOME", &xdg);
    let (guard, info) = spawn_hub(cmd, &expected);
    assert_valid_token(&info.token);
    assert_hub_json_exact(&expected, &info);
    assert_layout_modes(&expected);
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);
    assert!(
        !sandbox.fake_home.exists(),
        "XDG_DATA_HOME must be used instead of HOME"
    );
    drop(guard);

    // Empty TESSIK_HOME does not override the default home.
    let sandbox = Sandbox::new();
    let xdg = sandbox.root().join("xdg-data");
    let expected = xdg.join("tessik");
    let mut cmd = sandbox.base_command();
    cmd.env("TESSIK_HOME", "").env("XDG_DATA_HOME", &xdg);
    let (guard, info) = spawn_hub(cmd, &expected);
    assert_hub_json_exact(&expected, &info);
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);
    assert!(
        !sandbox.fake_home.exists(),
        "empty TESSIK_HOME must fall back to the default home"
    );
    drop(guard);

    // Empty XDG_DATA_HOME falls back to $HOME/.local/share/tessik.
    let sandbox = Sandbox::new();
    fs::create_dir_all(&sandbox.fake_home).expect("create fake home");
    set_mode(&sandbox.fake_home, 0o700);
    let expected = sandbox.fake_home.join(".local/share/tessik");
    let mut cmd = sandbox.base_command();
    cmd.env("XDG_DATA_HOME", "").env("HOME", &sandbox.fake_home);
    let (guard, info) = spawn_hub(cmd, &expected);
    assert_valid_token(&info.token);
    assert_hub_json_exact(&expected, &info);
    assert_layout_modes(&expected);
    assert_meta_ok(&get_meta(&info), "Tessik", &info.token);
    drop(guard);
}
