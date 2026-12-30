//! Real-binary external security tests for the Hub.
//!
//! Every test spawns the compiled `tessik-hub` binary against an isolated
//! temporary `TESSIK_HOME` and exercises the TES-44 security posture over raw
//! loopback TCP and the on-disk home layout.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::ExitStatus;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use tessik_store::Store;

mod common;

use common::{
    SENTINELS, Sentinels, assert_error_object, assert_log_files_sanitized, contains_bytes,
    log_file_entries, parse_structured_log_lines,
};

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
const LOG_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const LOG_ROTATION_THRESHOLD_BYTES: usize = 10 * 1024 * 1024;
const LOG_MAX_FILES: usize = 5;

type Header = (String, String);
type HeaderList = Vec<Header>;

/// Serializes real-binary tests within this test binary.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

struct Sandbox {
    // Keeps the temporary directory alive for the lifetime of the sandbox;
    // only the Unix-only startup refusal tests read its path.
    #[cfg_attr(not(unix), allow(dead_code))]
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

    #[cfg(unix)]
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
    base_url: String,
    token: String,
    port: u16,
}

struct HubGuard {
    child: Option<Child>,
}

impl HubGuard {
    #[cfg(target_os = "linux")]
    fn pid(&self) -> u32 {
        self.child
            .as_ref()
            .expect("hub process already collected")
            .id()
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

#[cfg(unix)]
struct ProcessOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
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
                    Some("hub.json still has previous start's contents".to_string())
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

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn assert_safe_headers(&self, context: &str) {
        for (name, value) in &self.headers {
            let lower = name.to_ascii_lowercase();
            assert!(
                !lower.starts_with("access-control-"),
                "{context}: unexpected CORS header {name}: {value}"
            );
            assert_ne!(
                lower, "set-cookie",
                "{context}: unexpected cookie header {name}: {value}"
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

fn assert_response_has_no_secret(response: &HttpResponse, secret: &str, context: &str) {
    let needle = secret.as_bytes();
    assert!(
        !contains_bytes(&response.body, needle),
        "{context}: response body leaked secret: {}",
        response.body_text()
    );
    for (name, value) in &response.headers {
        assert!(
            !contains_bytes(name.as_bytes(), needle) && !contains_bytes(value.as_bytes(), needle),
            "{context}: response header leaked secret: {name}: {value}"
        );
    }
}

fn assert_error_envelope(
    response: &HttpResponse,
    expected_status: u16,
    expected_code: &str,
    context: &str,
) -> Value {
    assert_eq!(
        response.status,
        expected_status,
        "{context}: unexpected status, body: {}",
        response.body_text()
    );
    response.assert_safe_headers(context);
    let content_type = response
        .header("content-type")
        .unwrap_or_else(|| panic!("{context}: missing content-type"));
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    assert_eq!(
        media_type, "application/json",
        "{context}: error response must be JSON, got {content_type:?}"
    );
    let value = response.json();
    let body_text = response.body_text();
    assert!(
        !body_text.to_ascii_lowercase().contains("<html"),
        "{context}: error response must not be HTML: {body_text}"
    );
    let _error = assert_error_object(&value, expected_code, context);
    let lower_body = body_text.to_ascii_lowercase();
    for forbidden in [
        "hub.db", "sqlite", "bearer ", "select ", "insert ", "pragma ", "/tmp/",
    ] {
        assert!(
            !lower_body.contains(forbidden),
            "{context}: error envelope leaked forbidden detail {forbidden:?}: {body_text}"
        );
    }
    value
}

fn assert_sanitized_error_response(
    response: &HttpResponse,
    expected_status: u16,
    expected_code: &str,
    expected_message: &str,
    context: &str,
) -> String {
    let value = assert_error_envelope(response, expected_status, expected_code, context);
    let error = value
        .get("error")
        .and_then(Value::as_object)
        .unwrap_or_else(|| {
            panic!(
                "{context}: missing error object in envelope: {}",
                response.body_text()
            )
        });
    assert_eq!(
        error.get("message").and_then(Value::as_str),
        Some(expected_message),
        "{context}: unexpected error message: {}",
        response.body_text()
    );
    error
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{context}: missing requestId"))
        .to_string()
}

fn error_request_id(value: &Value, context: &str) -> String {
    let request_id = value
        .get("error")
        .and_then(|error| error.get("requestId"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{context}: missing requestId in {value}"));
    assert!(
        !request_id.is_empty(),
        "{context}: requestId must be non-empty"
    );
    request_id.to_string()
}

fn wait_until(timeout: Duration, what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {what}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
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

#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(path)
        .unwrap_or_else(|err| panic!("metadata {}: {err}", path.display()))
        .permissions()
        .mode()
        & 0o777
}

fn assert_dir_mode(path: &Path, expected: u32, context: &str) {
    let meta = fs::symlink_metadata(path)
        .unwrap_or_else(|err| panic!("{context}: metadata {}: {err}", path.display()));
    assert!(
        !meta.file_type().is_symlink() && meta.is_dir(),
        "{context}: {} must be a real directory",
        path.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let actual = meta.permissions().mode() & 0o777;
        assert_eq!(
            actual,
            expected,
            "{context}: {} must have mode {expected:o}, got {actual:o}",
            path.display()
        );
    }
    #[cfg(not(unix))]
    {
        let _ = expected;
    }
}

fn assert_file_mode(path: &Path, expected: u32, context: &str) {
    let meta = fs::symlink_metadata(path)
        .unwrap_or_else(|err| panic!("{context}: metadata {}: {err}", path.display()));
    assert!(
        !meta.file_type().is_symlink() && meta.is_file(),
        "{context}: {} must be a regular file",
        path.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let actual = meta.permissions().mode() & 0o777;
        assert_eq!(
            actual,
            expected,
            "{context}: {} must have mode {expected:o}, got {actual:o}",
            path.display()
        );
    }
    #[cfg(not(unix))]
    {
        let _ = expected;
    }
}

fn walk_regular_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => panic!("list {}: {err}", dir.display()),
        };
        for entry in entries {
            let entry =
                entry.unwrap_or_else(|err| panic!("read entry in {}: {err}", dir.display()));
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .unwrap_or_else(|err| panic!("metadata {}: {err}", path.display()));
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let is_git_managed_root = dir == root
                    && path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| GIT_MANAGED_ROOTS.contains(&name));
                if !is_git_managed_root {
                    stack.push(path);
                }
            } else if meta.is_file() {
                files.push(path);
            }
        }
    }
    files
}

fn relative_display(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn request_ids_from_active_log(home: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(home.join("logs").join("hub.log")) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(id) = value.get("requestId").and_then(Value::as_str)
            && !id.is_empty()
        {
            ids.push(id.to_string());
        }
    }
    ids
}

fn wait_for_request_ids(home: &Path, ids: &[String]) {
    wait_until(LOG_TIMEOUT, "request log lines with requestId", || {
        let logged = request_ids_from_active_log(home);
        ids.iter().all(|id| logged.iter().any(|entry| entry == id))
    });
}

fn write_large_log(path: &Path, marker: &str, total_bytes: usize) {
    let file = File::create(path).unwrap_or_else(|err| panic!("create {}: {err}", path.display()));
    let mut writer = BufWriter::new(file);
    writer
        .write_all(marker.as_bytes())
        .unwrap_or_else(|err| panic!("write marker {}: {err}", path.display()));
    writer
        .write_all(b"\n")
        .unwrap_or_else(|err| panic!("write newline {}: {err}", path.display()));
    let written = marker.len() + 1;
    assert!(total_bytes > written, "total_bytes must exceed marker size");
    let chunk = vec![b'x'; 64 * 1024];
    let mut remaining = total_bytes - written;
    while remaining > 0 {
        let take = remaining.min(chunk.len());
        writer
            .write_all(&chunk[..take])
            .unwrap_or_else(|err| panic!("write filler {}: {err}", path.display()));
        remaining -= take;
    }
    writer
        .write_all(b"\n")
        .unwrap_or_else(|err| panic!("write trailing newline {}: {err}", path.display()));
    writer
        .flush()
        .unwrap_or_else(|err| panic!("flush {}: {err}", path.display()));
}

#[test]
fn startup_repairs_owner_only_modes_recursively_including_nested_files() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;

    fs::create_dir_all(home).expect("create home");
    set_mode(home, 0o755);
    for rel in OWNED_DIRS {
        let path = home.join(rel);
        fs::create_dir_all(&path).expect("create owned dir");
        set_mode(&path, 0o755);
    }

    let nested_dirs = [
        "sessions/sess-1",
        "omp/sessions/sess-1",
        "omp/sessions/sess-1/home",
        "artifacts/ab",
    ];
    for rel in nested_dirs {
        let path = home.join(rel);
        fs::create_dir_all(&path).expect("create nested owned dir");
        set_mode(&path, 0o755);
    }

    let artifact_sha = format!("ab{}", "0".repeat(62));
    let artifact_rel = format!("artifacts/ab/{artifact_sha}");
    let nested_files: Vec<(String, &[u8])> = vec![
        (
            "sessions/sess-1/transcript.jsonl".to_string(),
            b"session-transcript".as_slice(),
        ),
        (
            "omp/sessions/sess-1/home/agent.jsonl".to_string(),
            b"agent-jsonl".as_slice(),
        ),
        (artifact_rel.clone(), b"artifact-bytes".as_slice()),
        (
            "keys/nested-placeholder.dat".to_string(),
            b"key-bytes".as_slice(),
        ),
        ("logs/old.log".to_string(), b"old-log-bytes".as_slice()),
    ];
    for (rel, bytes) in &nested_files {
        let path = home.join(rel);
        fs::write(&path, bytes).unwrap_or_else(|err| panic!("write {}: {err}", path.display()));
        set_mode(&path, 0o644);
    }

    let config_contents = "hub_name = \"ModeHub\"\nport = 0\n";
    fs::write(home.join("config.toml"), config_contents).expect("write config.toml");
    fs::write(
        home.join("hub.json"),
        "{\"baseUrl\":\"http://127.0.0.1:1\",\"token\":\"stale\"}\n",
    )
    .expect("write stale hub.json");
    fs::write(home.join("hub.lock"), b"stale-lock").expect("write hub.lock");
    set_mode(&home.join("config.toml"), 0o644);
    set_mode(&home.join("hub.json"), 0o644);
    set_mode(&home.join("hub.lock"), 0o644);

    let (guard, info) = spawn_hub(sandbox.command(), home);
    let meta = http_request(info.port, "GET", "/api/meta", &[host_header(&info)], &[]);
    assert_eq!(meta.status, 200, "meta body: {}", meta.body_text());
    meta.assert_safe_headers("meta after mode repair");
    wait_until(LOG_TIMEOUT, "hub.log created", || {
        home.join("logs").join("hub.log").is_file()
    });

    let assert_all_modes = |context: &str| {
        assert_dir_mode(home, 0o700, context);
        for rel in OWNED_DIRS {
            assert_dir_mode(&home.join(rel), 0o700, &format!("{context} {rel}"));
        }
        for rel in nested_dirs {
            assert_dir_mode(&home.join(rel), 0o700, &format!("{context} {rel}"));
        }
        for rel in [
            "config.toml",
            "hub.json",
            "hub.lock",
            "hub.db",
            "logs/hub.log",
            "sessions/sess-1/transcript.jsonl",
            "omp/sessions/sess-1/home/agent.jsonl",
            "keys/nested-placeholder.dat",
            "logs/old.log",
        ] {
            let path = home.join(rel);
            if path.exists() {
                assert_file_mode(&path, 0o600, &format!("{context} {rel}"));
            }
        }
        let artifact_path = home.join(&artifact_rel);
        if artifact_path.exists() {
            assert_file_mode(&artifact_path, 0o600, &format!("{context} {artifact_rel}"));
        }
        for name in ["hub.db", "hub.db-wal", "hub.db-shm"] {
            let path = home.join(name);
            if path.exists() {
                assert_file_mode(&path, 0o600, &format!("{context} {name}"));
            }
        }
    };

    assert_all_modes("initial startup");
    assert!(home.join("hub.db").is_file(), "startup must create hub.db");
    assert!(
        home.join("logs").join("hub.log").is_file(),
        "startup must create logs/hub.log"
    );
    assert_eq!(
        fs::read_to_string(home.join("config.toml")).expect("read config"),
        config_contents,
        "mode repair must not rewrite config contents"
    );
    assert_eq!(
        fs::read(home.join(&artifact_rel)).expect("read nested artifact"),
        b"artifact-bytes",
        "startup must not remove fresh nested artifact content"
    );

    drop(guard);

    // Re-dirty every managed mode, including pre-existing sidecar files, and
    // prove the next startup repairs them all again.
    for rel in [
        "config.toml",
        "hub.json",
        "hub.lock",
        "hub.db",
        "hub.db-wal",
        "hub.db-shm",
        "logs/hub.log",
        "logs/old.log",
        "sessions/sess-1/transcript.jsonl",
        "omp/sessions/sess-1/home/agent.jsonl",
        "keys/nested-placeholder.dat",
    ] {
        let path = home.join(rel);
        if path.exists() {
            set_mode(&path, 0o644);
        }
    }
    if home.join(&artifact_rel).exists() {
        set_mode(&home.join(&artifact_rel), 0o644);
    }
    for rel in OWNED_DIRS.iter().copied().chain(nested_dirs) {
        let path = home.join(rel);
        if path.is_dir() {
            set_mode(&path, 0o755);
        }
    }
    set_mode(home, 0o755);

    let (_guard, _info) = spawn_hub(sandbox.command(), home);
    assert_all_modes("restart repair");
}

#[cfg(unix)]
#[test]
fn git_managed_roots_are_created_repaired_and_contents_untouched_across_restart() {
    use std::os::unix::fs::symlink;

    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;

    let (guard, _info) = spawn_hub(sandbox.command(), home);
    for root in GIT_MANAGED_ROOTS {
        assert_dir_mode(&home.join(root), 0o700, "fresh git-managed root");
    }
    drop(guard);

    let repo_dir = home.join("repos").join("clone-1");
    let nested = repo_dir.join("nested");
    fs::create_dir_all(&nested).expect("create managed repo contents");
    set_mode(&repo_dir, 0o755);
    set_mode(&nested, 0o777);
    let executable = repo_dir.join("run.sh");
    fs::write(&executable, b"#!/bin/sh\necho hi\n").expect("write executable");
    set_mode(&executable, 0o755);
    let world = repo_dir.join("world.txt");
    fs::write(&world, b"world").expect("write world file");
    set_mode(&world, 0o666);

    let outside = sandbox.root().join("outside-git-target");
    fs::write(&outside, b"outside-git-sentinel").expect("write outside target");
    set_mode(&outside, 0o644);
    let repo_link = repo_dir.join("link");
    symlink(&outside, &repo_link).expect("create symlink under repos");

    let workspace_dir = home.join("workspaces").join("ws-1");
    fs::create_dir_all(&workspace_dir).expect("create workspace contents");
    set_mode(&workspace_dir, 0o775);
    let workspace_file = workspace_dir.join("scratch.sh");
    fs::write(&workspace_file, b"scratch").expect("write workspace file");
    set_mode(&workspace_file, 0o755);
    let workspace_link = workspace_dir.join("link-out");
    symlink(&outside, &workspace_link).expect("create symlink under workspaces");

    // Dirty the managed roots and other owned paths to prove root repair and
    // continued recursive enforcement elsewhere.
    for root in GIT_MANAGED_ROOTS {
        set_mode(&home.join(root), 0o755);
    }
    let sessions = home.join("sessions");
    let session_dir = sessions.join("sess-1");
    fs::create_dir_all(&session_dir).expect("create nested session dir");
    let session_file = session_dir.join("transcript.jsonl");
    fs::write(&session_file, b"transcript").expect("write session file");
    set_mode(&sessions, 0o755);
    set_mode(&session_dir, 0o755);
    set_mode(&session_file, 0o644);
    let config = home.join("config.toml");
    fs::write(&config, b"hub_name = \"Tessik\"\n").expect("write config");
    set_mode(&config, 0o644);

    let assert_contents_untouched = |context: &str| {
        assert_eq!(
            fs::read(&executable).expect("read executable"),
            b"#!/bin/sh\necho hi\n",
            "{context}: executable content changed"
        );
        assert_eq!(
            fs::read(&world).expect("read world file"),
            b"world",
            "{context}: world file content changed"
        );
        assert_eq!(
            fs::read(&workspace_file).expect("read workspace file"),
            b"scratch",
            "{context}: workspace file content changed"
        );
        assert_eq!(
            fs::read(&outside).expect("read outside target"),
            b"outside-git-sentinel",
            "{context}: symlink target changed"
        );
        assert_eq!(
            mode_of(&repo_dir),
            0o755,
            "{context}: nested repo dir mode changed"
        );
        assert_eq!(
            mode_of(&nested),
            0o777,
            "{context}: nested repo dir mode changed"
        );
        assert_eq!(
            mode_of(&executable),
            0o755,
            "{context}: executable mode changed"
        );
        assert_eq!(mode_of(&world), 0o666, "{context}: world file mode changed");
        assert_eq!(
            mode_of(&workspace_dir),
            0o775,
            "{context}: workspace dir mode changed"
        );
        assert_eq!(
            mode_of(&workspace_file),
            0o755,
            "{context}: workspace file mode changed"
        );
        assert_eq!(mode_of(&outside), 0o644, "{context}: outside mode changed");
        assert!(
            fs::symlink_metadata(&repo_link)
                .expect("repo link metadata")
                .file_type()
                .is_symlink(),
            "{context}: symlink under repos was replaced"
        );
        assert!(
            fs::symlink_metadata(&workspace_link)
                .expect("workspace link metadata")
                .file_type()
                .is_symlink(),
            "{context}: symlink under workspaces was replaced"
        );
    };

    let (guard, _info) = spawn_hub(sandbox.command(), home);
    for root in GIT_MANAGED_ROOTS {
        assert_dir_mode(&home.join(root), 0o700, "repaired git-managed root");
    }
    assert_file_mode(&config, 0o600, "config repair");
    assert_dir_mode(&sessions, 0o700, "sessions repair");
    assert_dir_mode(&session_dir, 0o700, "nested session repair");
    assert_file_mode(&session_file, 0o600, "nested session file repair");
    assert_contents_untouched("startup");
    drop(guard);

    for root in GIT_MANAGED_ROOTS {
        set_mode(&home.join(root), 0o755);
    }
    let (_guard, _info) = spawn_hub(sandbox.command(), home);
    for root in GIT_MANAGED_ROOTS {
        assert_dir_mode(&home.join(root), 0o700, "restart git-managed root");
    }
    assert_contents_untouched("restart");
}

#[cfg(unix)]
#[test]
fn startup_refuses_symlink_or_file_git_managed_roots_before_mutation() {
    use std::os::unix::fs::symlink;

    let _serial = serial();

    for root in GIT_MANAGED_ROOTS {
        // Symlinked managed root.
        let sandbox = Sandbox::new();
        let home = &sandbox.home;
        fs::create_dir_all(home).expect("create home");
        set_mode(home, 0o755);
        let outside = sandbox.root().join("outside-root-target");
        fs::create_dir_all(&outside).expect("create outside dir");
        fs::write(outside.join("sentinel"), b"keep").expect("write outside sentinel");
        set_mode(&outside, 0o755);
        set_mode(&outside.join("sentinel"), 0o644);
        let config = home.join("config.toml");
        fs::write(&config, b"hub_name = \"Tessik\"\n").expect("write config");
        set_mode(&config, 0o644);
        symlink(&outside, home.join(root)).expect("create root symlink");

        let output = run_to_exit(sandbox.command(), STARTUP_TIMEOUT);
        assert!(
            !output.status.success(),
            "startup must refuse symlink {root}\nstdout: {}\nstderr: {}",
            output.stdout_str(),
            output.stderr_str()
        );
        assert!(
            output.stderr_str().contains("unsafe_path"),
            "refusal must be unsafe_path\nstderr: {}",
            output.stderr_str()
        );
        assert!(
            !home.join("hub.json").exists(),
            "refused startup must not write hub.json for symlink {root}"
        );
        assert_eq!(
            fs::read(outside.join("sentinel")).expect("read outside sentinel"),
            b"keep"
        );
        assert_eq!(mode_of(&outside), 0o755, "outside dir mode changed");
        assert_eq!(mode_of(home), 0o755, "home mode changed before refusal");
        assert_eq!(
            mode_of(&config),
            0o644,
            "config mode changed before refusal"
        );
        assert!(
            fs::symlink_metadata(home.join(root))
                .expect("root symlink metadata")
                .file_type()
                .is_symlink(),
            "root symlink must remain intact"
        );

        // Regular file where a managed root directory is required.
        let sandbox = Sandbox::new();
        let home = &sandbox.home;
        fs::create_dir_all(home).expect("create home");
        set_mode(home, 0o755);
        let file = home.join(root);
        fs::write(&file, b"not a directory").expect("write root file");
        set_mode(&file, 0o644);
        let output = run_to_exit(sandbox.command(), STARTUP_TIMEOUT);
        assert!(
            !output.status.success(),
            "startup must refuse file {root}\nstdout: {}\nstderr: {}",
            output.stdout_str(),
            output.stderr_str()
        );
        assert!(!home.join("hub.json").exists());
        assert_eq!(fs::read(&file).expect("read root file"), b"not a directory");
        assert_eq!(mode_of(&file), 0o644);
        assert_eq!(mode_of(home), 0o755);
        for missing in ["sessions", "omp", "artifacts", "logs", "keys"] {
            assert!(
                !home.join(missing).exists(),
                "refusal must not create {}",
                home.join(missing).display()
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn startup_refuses_symlinks_and_non_regular_entries_in_owned_tree_without_touching_targets() {
    use std::os::unix::fs::{FileTypeExt, symlink};
    use std::os::unix::net::UnixListener;

    let _serial = serial();

    // A symlink nested inside an owned directory tree.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let damaged = home.join("sessions").join("sess-1");
    fs::create_dir_all(&damaged).expect("create nested sessions dir");
    let outside_file = sandbox.root().join("outside-session-target");
    fs::write(&outside_file, b"outside-session-sentinel").expect("write outside target");
    let nested_symlink = damaged.join("transcript.jsonl");
    symlink(&outside_file, &nested_symlink).expect("create nested symlink");
    let output = run_to_exit(sandbox.command(), STARTUP_TIMEOUT);
    assert!(
        !output.status.success(),
        "startup must refuse nested symlink in owned tree\nstdout: {}\nstderr: {}",
        output.stdout_str(),
        output.stderr_str()
    );
    assert_eq!(
        fs::read(&outside_file).expect("read outside target"),
        b"outside-session-sentinel",
        "nested symlink refusal must not touch its target"
    );
    assert!(
        fs::symlink_metadata(&nested_symlink)
            .expect("nested symlink metadata")
            .file_type()
            .is_symlink(),
        "nested symlink must remain intact after refusal"
    );
    assert!(
        !home.join("hub.json").exists(),
        "refused startup must not write hub.json"
    );

    // A non-regular entry (Unix socket) in an owned tree.
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let keys = home.join("keys");
    fs::create_dir_all(&keys).expect("create keys dir");
    let sock_path = keys.join("not-regular.sock");
    let _listener = UnixListener::bind(&sock_path).expect("bind unix socket in owned tree");
    let output = run_to_exit(sandbox.command(), STARTUP_TIMEOUT);
    assert!(
        !output.status.success(),
        "startup must refuse non-regular entry in owned tree\nstdout: {}\nstderr: {}",
        output.stdout_str(),
        output.stderr_str()
    );
    assert!(
        fs::symlink_metadata(&sock_path)
            .expect("socket metadata")
            .file_type()
            .is_socket(),
        "non-regular owned entry must remain untouched"
    );
    assert!(
        !home.join("hub.json").exists(),
        "refused startup must not write hub.json"
    );

    // Symlinked hub.db-wal and hub.db-shm sidecars.
    for sidecar in ["hub.db-wal", "hub.db-shm"] {
        let sandbox = Sandbox::new();
        let home = &sandbox.home;
        let (guard, _info) = spawn_hub(sandbox.command(), home);
        drop(guard);
        let _ = fs::remove_file(home.join("hub.json"));

        let target = sandbox.root().join(format!("outside-{sidecar}"));
        fs::write(&target, b"outside-sidecar-sentinel").expect("write outside sidecar target");
        let path = home.join(sidecar);
        if path.exists() {
            fs::remove_file(&path).expect("remove existing sidecar");
        }
        symlink(&target, &path).expect("create sidecar symlink");

        let output = run_to_exit(sandbox.command(), STARTUP_TIMEOUT);
        assert!(
            !output.status.success(),
            "startup must refuse symlinked {sidecar}\nstdout: {}\nstderr: {}",
            output.stdout_str(),
            output.stderr_str()
        );
        assert_eq!(
            fs::read(&target).expect("read outside sidecar target"),
            b"outside-sidecar-sentinel",
            "symlinked {sidecar} refusal must not touch its target"
        );
        assert!(
            fs::symlink_metadata(&path)
                .expect("sidecar symlink metadata")
                .file_type()
                .is_symlink(),
            "symlinked {sidecar} must remain a symlink after refusal"
        );
        assert!(
            !home.join("hub.json").exists(),
            "refused startup must not write hub.json for symlinked {sidecar}"
        );
    }
}

#[test]
fn http_rejects_non_exact_host_headers() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (_guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let valid_host = format!("127.0.0.1:{}", info.port);
    let wrong_port = info.port.checked_add(1).unwrap_or(info.port - 1);

    let cases: Vec<(&str, HeaderList)> = vec![
        (
            "localhost",
            vec![header("Host", &format!("localhost:{}", info.port))],
        ),
        (
            "wrong port",
            vec![header("Host", &format!("127.0.0.1:{wrong_port}"))],
        ),
        ("missing Host", vec![]),
        (
            "duplicate Host",
            vec![header("Host", &valid_host), header("Host", &valid_host)],
        ),
        (
            "Host with trailing path",
            vec![header("Host", &format!("{valid_host}/"))],
        ),
    ];

    for (context, headers) in &cases {
        let response = http_request(info.port, "GET", "/api/meta", headers, &[]);
        assert_error_envelope(&response, 403, "forbidden", context);
    }

    let valid = http_request(
        info.port,
        "GET",
        "/api/meta",
        &[header("Host", &valid_host)],
        &[],
    );
    assert_eq!(
        valid.status,
        200,
        "exact loopback Host must be accepted: {}",
        valid.body_text()
    );
    valid.assert_safe_headers("exact loopback Host");

    // HTTP field values allow optional trailing whitespace; hyper/httparse
    // trims it before the Host middleware sees the value.
    let valid_trailing_ows = http_request(
        info.port,
        "GET",
        "/api/meta",
        &[header("Host", &format!("{valid_host} "))],
        &[],
    );
    assert_eq!(
        valid_trailing_ows.status,
        200,
        "loopback Host with trailing OWS must parse to the exact Host: {}",
        valid_trailing_ows.body_text()
    );
    valid_trailing_ows.assert_safe_headers("exact loopback Host with trailing OWS");
}

#[test]
fn origin_allowlist_rejects_arbitrary_duplicate_trailing_slash_and_other_scheme() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let dev_origin = "http://127.0.0.1:5173";
    let mut cmd = sandbox.command();
    cmd.env("TESSIK_DEV_ORIGIN", dev_origin);
    let (_guard, info) = spawn_hub(cmd, &sandbox.home);

    let originless = http_request(
        info.port,
        "GET",
        "/api/snapshot",
        &[host_header(&info), auth_header(&info)],
        &[],
    );
    assert_eq!(
        originless.status,
        200,
        "originless bearer request must work: {}",
        originless.body_text()
    );
    originless.assert_safe_headers("originless snapshot");
    assert_response_has_no_secret(&originless, &info.token, "originless snapshot");

    for allowed in ["tauri://localhost", "http://tauri.localhost", dev_origin] {
        let headers = vec![
            host_header(&info),
            auth_header(&info),
            header("Origin", allowed),
        ];
        let response = http_request(info.port, "GET", "/api/snapshot", &headers, &[]);
        assert_eq!(
            response.status,
            200,
            "allowed origin {allowed} must pass: {}",
            response.body_text()
        );
        response.assert_safe_headers(&format!("allowed origin {allowed}"));
        assert_response_has_no_secret(&response, &info.token, &format!("allowed origin {allowed}"));
    }

    for rejected in [
        "https://evil.example",
        "tauri://localhost/",
        "http://tauri.localhost/",
        "https://tauri.localhost",
        "http://localhost:5173",
        "null",
    ] {
        let headers = vec![
            host_header(&info),
            auth_header(&info),
            header("Origin", rejected),
        ];
        let response = http_request(info.port, "GET", "/api/snapshot", &headers, &[]);
        let value = assert_error_envelope(
            &response,
            403,
            "forbidden",
            &format!("rejected origin {rejected}"),
        );
        assert!(!value.to_string().contains(&info.token));
    }

    let duplicate_same = vec![
        host_header(&info),
        auth_header(&info),
        header("Origin", "tauri://localhost"),
        header("Origin", "tauri://localhost"),
    ];
    let response = http_request(info.port, "GET", "/api/snapshot", &duplicate_same, &[]);
    assert_error_envelope(&response, 403, "forbidden", "duplicate same Origin");

    let duplicate_different = vec![
        host_header(&info),
        auth_header(&info),
        header("Origin", "tauri://localhost"),
        header("Origin", dev_origin),
    ];
    let response = http_request(info.port, "GET", "/api/snapshot", &duplicate_different, &[]);
    assert_error_envelope(&response, 403, "forbidden", "duplicate different Origin");

    let meta_originless = http_request(info.port, "GET", "/api/meta", &[host_header(&info)], &[]);
    assert_eq!(meta_originless.status, 200);
    meta_originless.assert_safe_headers("originless meta");
}

#[test]
fn bearer_auth_requires_exact_bearer_and_rejects_query_tokens() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (_guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let host = host_header(&info);

    let cases: Vec<(&str, HeaderList)> = vec![
        ("missing bearer", vec![host.clone()]),
        (
            "wrong bearer",
            vec![host.clone(), header("Authorization", "Bearer wrong-token")],
        ),
        (
            "basic scheme",
            vec![
                host.clone(),
                header("Authorization", &format!("Basic {}", info.token)),
            ],
        ),
        (
            "lowercase bearer",
            vec![
                host.clone(),
                header("Authorization", &format!("bearer {}", info.token)),
            ],
        ),
        (
            "bearer without separator",
            vec![
                host.clone(),
                header("Authorization", &format!("Bearer{}", info.token)),
            ],
        ),
        (
            "empty bearer",
            vec![host.clone(), header("Authorization", "Bearer ")],
        ),
        (
            "duplicate bearer",
            vec![host.clone(), auth_header(&info), auth_header(&info)],
        ),
        (
            "duplicate with wrong bearer",
            vec![
                host.clone(),
                auth_header(&info),
                header("Authorization", "Bearer wrong"),
            ],
        ),
    ];

    for (context, headers) in &cases {
        let response = http_request(info.port, "GET", "/api/snapshot", headers, &[]);
        assert_error_envelope(&response, 401, "unauthorized", context);
        assert_response_has_no_secret(&response, &info.token, context);
    }

    let query_token = format!("/api/snapshot?token={}", info.token);
    let response = http_request(
        info.port,
        "GET",
        &query_token,
        std::slice::from_ref(&host),
        &[],
    );
    assert_error_envelope(&response, 401, "unauthorized", "query token without bearer");
    assert_response_has_no_secret(&response, &info.token, "query token error");

    let query_token_meta = format!("/api/meta?token={}", info.token);
    let meta = http_request(
        info.port,
        "GET",
        &query_token_meta,
        std::slice::from_ref(&host),
        &[],
    );
    assert_eq!(
        meta.status,
        200,
        "meta remains unauthenticated; token in query must not grant anything: {}",
        meta.body_text()
    );
    meta.assert_safe_headers("meta with query token");

    let valid = http_request(
        info.port,
        "GET",
        "/api/snapshot",
        &[host, auth_header(&info)],
        &[],
    );
    assert_eq!(
        valid.status,
        200,
        "exact bearer must succeed: {}",
        valid.body_text()
    );
    valid.assert_safe_headers("valid bearer snapshot");
    assert_response_has_no_secret(&valid, &info.token, "valid bearer snapshot");
}

#[test]
fn no_static_ui_or_auth_session_endpoint_and_no_cors_or_cookies() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (_guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    for path in ["/", "/index.html", "/assets/app.js"] {
        let headers = vec![host_header(&info), auth_header(&info)];
        let response = http_request(info.port, "GET", path, &headers, &[]);
        assert_error_envelope(&response, 404, "not_found", &format!("static path {path}"));
        assert_response_has_no_secret(&response, &info.token, &format!("static path {path}"));

        let unauth_headers = vec![host_header(&info)];
        let unauth = http_request(info.port, "GET", path, &unauth_headers, &[]);
        assert_error_envelope(
            &unauth,
            401,
            "unauthorized",
            &format!("unauthenticated static path {path}"),
        );
        assert_response_has_no_secret(&unauth, &info.token, &format!("unauth static path {path}"));
    }

    let session_unauth = http_request(
        info.port,
        "GET",
        "/api/auth/session",
        &[host_header(&info)],
        &[],
    );
    assert_error_envelope(&session_unauth, 401, "unauthorized", "unauth auth/session");
    assert_response_has_no_secret(&session_unauth, &info.token, "unauth auth/session");

    let session_auth = http_request(
        info.port,
        "GET",
        "/api/auth/session",
        &[host_header(&info), auth_header(&info)],
        &[],
    );
    assert_error_envelope(&session_auth, 404, "not_found", "auth/session with bearer");
    assert_response_has_no_secret(&session_auth, &info.token, "auth/session with bearer");

    let options = http_request(
        info.port,
        "OPTIONS",
        "/api/snapshot",
        &[
            host_header(&info),
            header("Origin", "tauri://localhost"),
            header("Access-Control-Request-Method", "GET"),
        ],
        &[],
    );
    options.assert_safe_headers("OPTIONS preflight");
}

#[test]
fn token_never_appears_in_urls_responses_state_or_logs() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let (_guard, info) = spawn_hub(sandbox.command(), home);

    assert_eq!(
        info.base_url,
        format!("http://127.0.0.1:{}", info.port),
        "hub.json baseUrl must be the exact loopback URL"
    );
    assert!(
        !info.base_url.contains(&info.token),
        "hub.json baseUrl must never contain the token"
    );
    assert_file_mode(&home.join("hub.json"), 0o600, "hub.json");

    let meta = http_request(
        info.port,
        "GET",
        &format!("/api/meta?token={}", info.token),
        &[host_header(&info)],
        &[],
    );
    assert_eq!(meta.status, 200);
    meta.assert_safe_headers("meta token scan");
    assert_response_has_no_secret(&meta, &info.token, "meta token scan");

    let snapshot = http_request(
        info.port,
        "GET",
        "/api/snapshot",
        &[host_header(&info), auth_header(&info)],
        &[],
    );
    assert_eq!(snapshot.status, 200);
    snapshot.assert_safe_headers("snapshot token scan");
    assert_response_has_no_secret(&snapshot, &info.token, "snapshot token scan");

    let events = http_request(
        info.port,
        "GET",
        "/api/events",
        &[host_header(&info), auth_header(&info)],
        &[],
    );
    assert_eq!(events.status, 200);
    events.assert_safe_headers("events token scan");
    assert_response_has_no_secret(&events, &info.token, "events token scan");

    let unauthorized = http_request(
        info.port,
        "GET",
        "/api/snapshot",
        &[host_header(&info)],
        &[],
    );
    assert_error_envelope(
        &unauthorized,
        401,
        "unauthorized",
        "error response token scan",
    );
    assert_response_has_no_secret(&unauthorized, &info.token, "error response token scan");

    let bad_command_body = json!({
        "commandId": "   ",
        "command": {"type": "set_hub_name", "content": {"hubName": "x"}}
    })
    .to_string();
    let bad_command = http_request(
        info.port,
        "POST",
        "/api/commands",
        &[
            host_header(&info),
            auth_header(&info),
            header("Content-Type", "application/json"),
        ],
        bad_command_body.as_bytes(),
    );
    assert_error_envelope(
        &bad_command,
        400,
        "invalid_command",
        "command error token scan",
    );
    assert_response_has_no_secret(&bad_command, &info.token, "command error token scan");

    wait_until(LOG_TIMEOUT, "hub request log lines", || {
        let log_ids = request_ids_from_active_log(home);
        !log_ids.is_empty()
    });

    let token_bytes = info.token.as_bytes();
    let mut token_files = Vec::new();
    for path in walk_regular_files(home) {
        let bytes = fs::read(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        if contains_bytes(&bytes, token_bytes) {
            token_files.push(relative_display(home, &path));
        }
    }
    assert_eq!(
        token_files,
        vec!["hub.json".to_string()],
        "hub.json must be the only file containing the bootstrap token"
    );

    assert!(
        home.join("hub.db").is_file(),
        "hub.db must exist for state scan"
    );
    let config = fs::read(home.join("config.toml")).expect("read config.toml");
    assert!(!contains_bytes(&config, token_bytes));
    for (name, path) in log_file_entries(&home.join("logs")) {
        let bytes = fs::read(&path).unwrap_or_else(|err| panic!("read {name}: {err}"));
        assert!(
            !contains_bytes(&bytes, token_bytes),
            "log file {name} must not contain the bootstrap token"
        );
    }
}

#[test]
fn log_rotation_redaction_and_request_ids_are_enforced() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let logs_dir = home.join("logs");
    fs::create_dir_all(&logs_dir).expect("create logs dir");
    set_mode(&logs_dir, 0o755);

    let pid = std::process::id();
    let old_active_marker = format!("OLD_ACTIVE_LOG_MARKER_{pid}");
    let seed_markers: Vec<String> = (1..=4)
        .map(|index| format!("ROTATED_SEED_{index}_MARKER_{pid}"))
        .collect();

    let active_path = logs_dir.join("hub.log");
    write_large_log(
        &active_path,
        &old_active_marker,
        LOG_ROTATION_THRESHOLD_BYTES + 4096,
    );
    set_mode(&active_path, 0o644);
    for (index, marker) in seed_markers.iter().enumerate() {
        let path = logs_dir.join(format!("hub.log.{}", index + 1));
        fs::write(&path, format!("{marker}\n")).expect("write seeded rotated log");
        set_mode(&path, 0o644);
    }

    let (guard, info) = spawn_hub(sandbox.command(), home);

    let secret_marker = format!("SECRET_REQUEST_MARKER_{pid}_9f3a");
    let bad_command_body = json!({
        "commandId": "   ",
        "command": {
            "type": "set_hub_name",
            "content": {"hubName": secret_marker}
        }
    })
    .to_string();

    // 1. Unauthorized request with the marker in Authorization, X-Api-Key,
    //    and the query string.
    let unauthorized = http_request(
        info.port,
        "GET",
        &format!("/api/snapshot?token={secret_marker}&secret={secret_marker}"),
        &[
            host_header(&info),
            header("Authorization", &format!("Bearer {secret_marker}")),
            header("X-Api-Key", &secret_marker),
        ],
        &[],
    );
    let unauthorized_error = assert_error_envelope(
        &unauthorized,
        401,
        "unauthorized",
        "requestId redaction unauthorized request",
    );
    assert_response_has_no_secret(&unauthorized, &secret_marker, "unauthorized marker leak");
    assert_response_has_no_secret(&unauthorized, &info.token, "unauthorized token leak");
    let request_id_a = error_request_id(&unauthorized_error, "unauthorized request");

    // 2. Unauthenticated meta request with marker in query and API-key header.
    let meta = http_request(
        info.port,
        "GET",
        &format!("/api/meta?token={secret_marker}&q={secret_marker}"),
        &[host_header(&info), header("X-Api-Key", &secret_marker)],
        &[],
    );
    assert_eq!(meta.status, 200, "meta body: {}", meta.body_text());
    meta.assert_safe_headers("meta marker redaction");
    assert_response_has_no_secret(&meta, &secret_marker, "meta marker leak");

    // 3. Authenticated invalid command with marker in query, API-key header,
    //    and request body.
    let bad_command = http_request(
        info.port,
        "POST",
        &format!("/api/commands?q={secret_marker}"),
        &[
            host_header(&info),
            auth_header(&info),
            header("X-Api-Key", &secret_marker),
            header("Content-Type", "application/json"),
        ],
        bad_command_body.as_bytes(),
    );
    let bad_command_error = assert_error_envelope(
        &bad_command,
        400,
        "invalid_command",
        "requestId redaction command request",
    );
    assert_response_has_no_secret(&bad_command, &secret_marker, "command marker leak");
    assert_response_has_no_secret(&bad_command, &info.token, "command token leak");
    let request_id_b = error_request_id(&bad_command_error, "invalid command request");

    // 4. Valid token in query string without bearer must not authenticate.
    let query_auth = http_request(
        info.port,
        "GET",
        &format!("/api/snapshot?token={}", info.token),
        &[host_header(&info)],
        &[],
    );
    assert_error_envelope(&query_auth, 401, "unauthorized", "query token auth");
    assert_response_has_no_secret(&query_auth, &info.token, "query token auth response");

    // 5. Normal authenticated request.
    let snapshot = http_request(
        info.port,
        "GET",
        "/api/snapshot",
        &[host_header(&info), auth_header(&info)],
        &[],
    );
    assert_eq!(
        snapshot.status,
        200,
        "snapshot body: {}",
        snapshot.body_text()
    );
    assert_response_has_no_secret(&snapshot, &info.token, "snapshot token leak");

    let request_ids = [request_id_a.clone(), request_id_b.clone()];
    wait_for_request_ids(home, &request_ids);

    wait_until(LOG_TIMEOUT, "rotated log files to settle", || {
        let entries = log_file_entries(&logs_dir);
        entries.len() == LOG_MAX_FILES
            && entries
                .iter()
                .any(|(name, _)| name == "hub.log" && !request_ids_from_active_log(home).is_empty())
    });

    let entries = log_file_entries(&logs_dir);
    let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        entries.len(),
        LOG_MAX_FILES,
        "at most {LOG_MAX_FILES} log files may exist, got {names:?}"
    );
    assert_eq!(
        names,
        vec![
            "hub.log",
            "hub.log.1",
            "hub.log.2",
            "hub.log.3",
            "hub.log.4"
        ],
        "unexpected log file set"
    );
    assert!(
        !std::path::Path::new(&logs_dir.join("hub.log.5")).exists(),
        "log rotation must drop the oldest file instead of creating hub.log.5"
    );

    assert_dir_mode(&logs_dir, 0o700, "logs dir");
    for (name, path) in &entries {
        assert_file_mode(path, 0o600, name);
        let bytes = fs::read(path).unwrap_or_else(|err| panic!("read {name}: {err}"));
        assert!(
            !contains_bytes(&bytes, secret_marker.as_bytes()),
            "log file {name} leaked request secret marker"
        );
        assert!(
            !contains_bytes(&bytes, info.token.as_bytes()),
            "log file {name} leaked bootstrap token"
        );
    }

    let active_text = fs::read_to_string(logs_dir.join("hub.log")).expect("read active log");
    let active_values = parse_structured_log_lines(&active_text, "active hub.log");
    let logged_ids: Vec<&str> = active_values
        .iter()
        .filter_map(|value| value.get("requestId").and_then(Value::as_str))
        .collect();
    assert!(
        logged_ids.iter().all(|id| !id.is_empty()),
        "requestId values in request log lines must be non-empty"
    );
    for request_id in &request_ids {
        assert!(
            logged_ids.iter().any(|logged| *logged == request_id),
            "active hub.log must contain a structured request line with requestId {request_id}; ids={logged_ids:?}"
        );
    }

    let rotated_1 = fs::read_to_string(logs_dir.join("hub.log.1")).expect("read hub.log.1");
    let rotated_2 = fs::read_to_string(logs_dir.join("hub.log.2")).expect("read hub.log.2");
    let rotated_3 = fs::read_to_string(logs_dir.join("hub.log.3")).expect("read hub.log.3");
    let rotated_4 = fs::read_to_string(logs_dir.join("hub.log.4")).expect("read hub.log.4");
    assert!(
        rotated_1.contains(&old_active_marker),
        "previous active log must shift to hub.log.1"
    );
    assert!(
        rotated_2.contains(&seed_markers[0]),
        "hub.log.1 must shift to hub.log.2"
    );
    assert!(
        rotated_3.contains(&seed_markers[1]),
        "hub.log.2 must shift to hub.log.3"
    );
    assert!(
        rotated_4.contains(&seed_markers[2]),
        "hub.log.3 must shift to hub.log.4"
    );
    let dropped_marker = &seed_markers[3];
    for (name, path) in log_file_entries(&logs_dir) {
        let bytes = fs::read(&path).unwrap_or_else(|err| panic!("read {name}: {err}"));
        assert!(
            !contains_bytes(&bytes, dropped_marker.as_bytes()),
            "oldest seeded marker must be dropped, but found it in {name}"
        );
    }

    drop(guard);
}

#[test]
fn log_rotation_does_not_rotate_below_ten_mib_threshold() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let logs_dir = home.join("logs");
    fs::create_dir_all(&logs_dir).expect("create logs dir");
    set_mode(&logs_dir, 0o755);

    let pid = std::process::id();
    let marker = format!("UNDER_THRESHOLD_MARKER_{pid}");
    let target_size: usize = 9 * 1024 * 1024;
    let prefix = format!("{marker}\n");
    let filler_len = target_size.saturating_sub(prefix.len() + 1);
    let mut initial = Vec::with_capacity(prefix.len() + filler_len + 1);
    initial.extend_from_slice(prefix.as_bytes());
    initial.resize(initial.len() + filler_len, b'y');
    initial.push(b'\n');
    let initial_len = initial.len();
    fs::write(logs_dir.join("hub.log"), &initial).expect("write under-threshold log");
    set_mode(&logs_dir.join("hub.log"), 0o644);

    let (_guard, info) = spawn_hub(sandbox.command(), home);

    let response = http_request(
        info.port,
        "GET",
        "/api/snapshot",
        &[host_header(&info)],
        &[],
    );
    let error = assert_error_envelope(&response, 401, "unauthorized", "under-threshold request");
    let request_id = error_request_id(&error, "under-threshold request");

    wait_until(
        LOG_TIMEOUT,
        "appended request log line below threshold",
        || {
            let Ok(bytes) = fs::read(logs_dir.join("hub.log")) else {
                return false;
            };
            if bytes.len() <= initial_len || !bytes.starts_with(&initial) {
                return false;
            }
            let Ok(tail) = std::str::from_utf8(&bytes[initial_len..]) else {
                return false;
            };
            tail.lines().any(|line| {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    return false;
                }
                serde_json::from_str::<Value>(trimmed)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("requestId")
                            .and_then(Value::as_str)
                            .map(|id| id == request_id)
                    })
                    .unwrap_or(false)
            })
        },
    );

    let entries = log_file_entries(&logs_dir);
    assert_eq!(
        entries.len(),
        1,
        "a log below 10 MiB must not rotate, got {:?}",
        entries
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
    );
    assert_eq!(entries[0].0, "hub.log");
    assert_dir_mode(&logs_dir, 0o700, "logs dir below threshold");
    assert_file_mode(&logs_dir.join("hub.log"), 0o600, "hub.log below threshold");
    let contents = fs::read(logs_dir.join("hub.log")).expect("read active log");
    assert!(
        contains_bytes(&contents, marker.as_bytes()),
        "under-threshold active log must retain its existing contents"
    );
}

#[test]
fn error_envelopes_and_logs_never_leak_sentinels_or_secrets() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let (_guard, info) = spawn_hub(sandbox.command(), home);

    let Sentinels {
        internal_path,
        sql_select,
        sql_insert,
        sql_pragma,
        omp_stderr,
        prompt,
        tool_args,
        tool_result,
        transcript,
        raw_frame,
        bearer_token,
        api_key,
        sk_token,
        query_key,
        query_value,
    } = SENTINELS;

    let payload_sentinels = SENTINELS.all(info.token.as_str());

    let check = |response: &HttpResponse,
                 expected_status: u16,
                 expected_code: &str,
                 expected_message: &str,
                 context: &str|
     -> String {
        for sentinel in payload_sentinels.iter().copied() {
            assert_response_has_no_secret(response, sentinel, context);
        }
        assert_sanitized_error_response(
            response,
            expected_status,
            expected_code,
            expected_message,
            context,
        )
    };

    let debug_header = format!(
        "{internal_path} {sql_select} {sql_insert} {sql_pragma} {omp_stderr} {prompt} {tool_args} {tool_result} {transcript} {raw_frame}"
    );
    let sensitive_query = |path: &str| {
        format!(
            "{path}?{query_key}={query_value}&prompt={prompt}&toolArgs={tool_args}&toolResult={tool_result}&transcript={transcript}&raw={raw_frame}&omp={omp_stderr}&apiKey={api_key}&bearer={bearer_token}"
        )
    };
    let authenticated_headers = |extra: Vec<Header>| {
        let mut headers = vec![
            host_header(&info),
            auth_header(&info),
            header("X-Api-Key", api_key),
            header("X-Debug", &debug_header),
        ];
        headers.extend(extra);
        headers
    };

    let mut request_ids = Vec::new();

    // Secret-like values in the request path are redacted in logs.
    let secret_path = format!(
        "/api/snapshot/{}/{}/x-api-key:{}/token={}",
        info.token, sk_token, api_key, api_key
    );
    let response = http_request(info.port, "GET", &secret_path, &[host_header(&info)], &[]);
    let request_id = check(
        &response,
        401,
        "unauthorized",
        "unauthorized",
        "secret markers in request path",
    );
    request_ids.push(request_id);

    // Unauthenticated request carrying sentinels in query, headers, and body.
    let response = http_request(
        info.port,
        "GET",
        &sensitive_query("/api/snapshot"),
        &[
            host_header(&info),
            header("Authorization", &format!("Bearer {bearer_token}")),
            header("X-Api-Key", api_key),
            header("X-Debug", &debug_header),
        ],
        &[],
    );
    let request_id = check(
        &response,
        401,
        "unauthorized",
        "unauthorized",
        "unauthenticated request with sentinels",
    );
    request_ids.push(request_id);

    // A successful request with query and header sentinels is not logged with
    // either query string or headers.
    let meta = http_request(
        info.port,
        "GET",
        &sensitive_query("/api/meta"),
        &[
            host_header(&info),
            header("X-Api-Key", api_key),
            header("X-Debug", &debug_header),
        ],
        &[],
    );
    assert_eq!(meta.status, 200, "meta body: {}", meta.body_text());
    meta.assert_safe_headers("meta with sentinel query and headers");
    for sentinel in payload_sentinels.iter().copied() {
        assert_response_has_no_secret(&meta, sentinel, "meta with sentinels");
    }

    let response = http_request(
        info.port,
        "GET",
        &sensitive_query("/api/events"),
        &authenticated_headers(Vec::new()),
        &[],
    );
    let request_id = check(
        &response,
        400,
        "invalid_command",
        "invalid query",
        "events unknown query parameter",
    );
    request_ids.push(request_id);

    let response = http_request(
        info.port,
        "GET",
        &format!("/api/events?limit={prompt}"),
        &authenticated_headers(Vec::new()),
        &[],
    );
    let request_id = check(
        &response,
        400,
        "invalid_command",
        "invalid limit",
        "events invalid limit",
    );
    request_ids.push(request_id);

    let response = http_request(
        info.port,
        "GET",
        &format!("/api/events?afterSeq={raw_frame}"),
        &authenticated_headers(Vec::new()),
        &[],
    );
    let request_id = check(
        &response,
        400,
        "invalid_command",
        "invalid query",
        "events invalid sequence",
    );
    request_ids.push(request_id);

    let response = http_request(
        info.port,
        "GET",
        &format!("/api/cards/card-1/messages?limit={prompt}"),
        &authenticated_headers(Vec::new()),
        &[],
    );
    let request_id = check(
        &response,
        400,
        "invalid_command",
        "invalid limit",
        "card messages invalid limit",
    );
    request_ids.push(request_id);

    let response = http_request(
        info.port,
        "GET",
        &format!("/api/cards/card-1/messages?after={transcript}"),
        &authenticated_headers(Vec::new()),
        &[],
    );
    let request_id = check(
        &response,
        404,
        "not_found",
        "not found",
        "card messages unknown card",
    );
    request_ids.push(request_id);

    // Malformed JSON body carrying sentinels.
    let malformed_body = json!({
        "commandId": "cmd-malformed",
        "internalPath": internal_path,
        "sqlSelect": sql_select,
        "sqlInsert": sql_insert,
        "sqlPragma": sql_pragma,
        "ompStderr": omp_stderr,
        "prompt": prompt,
        "toolArgs": tool_args,
        "toolResult": tool_result,
        "transcript": transcript,
        "rawFrame": raw_frame,
        "bearer": bearer_token,
        "apiKey": api_key,
        "skToken": sk_token,
    })
    .to_string();
    let response = http_request(
        info.port,
        "POST",
        &sensitive_query("/api/commands"),
        &authenticated_headers(vec![header("Content-Type", "application/json")]),
        malformed_body.as_bytes(),
    );
    let request_id = check(
        &response,
        400,
        "invalid_command",
        "invalid command request",
        "malformed command body with sentinels",
    );
    request_ids.push(request_id);

    // Validation failure with sentinels in a command field.
    let blank_command_id_body = json!({
        "commandId": "   ",
        "command": {
            "type": "set_hub_name",
            "content": {
                "hubName": format!("{prompt} {tool_args} {tool_result} {transcript} {raw_frame} {omp_stderr} {internal_path} {sql_select} {sql_insert} {sql_pragma}")
            }
        }
    })
    .to_string();
    let response = http_request(
        info.port,
        "POST",
        &sensitive_query("/api/commands"),
        &authenticated_headers(vec![header("Content-Type", "application/json")]),
        blank_command_id_body.as_bytes(),
    );
    let request_id = check(
        &response,
        400,
        "invalid_command",
        "commandId must not be empty",
        "blank commandId with sentinel hub name",
    );
    request_ids.push(request_id);

    let blank_hub_name_body = json!({
        "commandId": "cmd-blank-hub-name",
        "command": {"type": "set_hub_name", "content": {"hubName": "   "}}
    })
    .to_string();
    let response = http_request(
        info.port,
        "POST",
        &sensitive_query("/api/commands"),
        &authenticated_headers(vec![header("Content-Type", "application/json")]),
        blank_hub_name_body.as_bytes(),
    );
    let request_id = check(
        &response,
        400,
        "invalid_command",
        "hub name must not be empty",
        "blank hubName with sentinel query and headers",
    );
    request_ids.push(request_id);

    // Command against missing state with sentinels in the command payload.
    let missing_card_body = json!({
        "commandId": "0190d8f0-0000-7000-8000-000000000777",
        "command": {
            "type": "answer_card",
            "content": {
                "cardId": format!("{prompt}-{raw_frame}"),
                "actionId": format!("{tool_args}-{tool_result}"),
                "answers": [{"name": transcript, "value": omp_stderr}]
            }
        }
    })
    .to_string();
    let response = http_request(
        info.port,
        "POST",
        &sensitive_query("/api/commands"),
        &authenticated_headers(vec![header("Content-Type", "application/json")]),
        missing_card_body.as_bytes(),
    );
    let request_id = check(
        &response,
        404,
        "not_found",
        "not found",
        "missing card command with sentinels",
    );
    request_ids.push(request_id);

    wait_for_request_ids(home, &request_ids);

    let logs_dir = home.join("logs");
    let combined_logs = assert_log_files_sanitized(
        &logs_dir,
        &payload_sentinels,
        &["X-Api-Key", "X-Debug", "Authorization"],
        "error envelope request logs",
    );
    assert!(
        combined_logs.contains("[redacted]"),
        "logs must show redaction of secret-like request path values"
    );
}

#[test]
fn internal_error_envelope_never_leaks_server_side_or_persistent_details() {
    let _serial = serial();
    let Sentinels {
        internal_path,
        sql_select,
        sql_insert,
        sql_pragma,
        omp_stderr,
        prompt,
        tool_args,
        tool_result,
        transcript,
        raw_frame,
        bearer_token,
        api_key,
        sk_token,
        query_key,
        query_value,
    } = SENTINELS;
    let persistent_detail = format!(
        "PERSISTENT_SETTING_SENTINEL_1f7c {internal_path} {sql_select} {sql_insert} {sql_pragma} {omp_stderr} {prompt} {tool_args} {tool_result} {transcript} {raw_frame} {bearer_token} {api_key} {sk_token} {query_key} {query_value}"
    );

    let cases = [
        (
            "hub_name",
            json!({ "detail": persistent_detail.clone() }).to_string(),
        ),
        (
            "model_roles",
            json!({
                "mind": {
                    "provider": "deepseek",
                    "modelId": persistent_detail.clone(),
                    "thinkingLevel": "bogus"
                }
            })
            .to_string(),
        ),
        (
            "provider_status",
            json!({ "deepseek": { "verification": persistent_detail.clone() } }).to_string(),
        ),
    ];
    for (setting_key, bad_setting) in cases {
        let sandbox = Sandbox::new();
        let home = &sandbox.home;
        // A malformed persisted setting makes the Hub fail an otherwise valid
        // snapshot request; meta parses only the stored hub name, so malformed
        // model role or provider status settings leave it working.
        fs::create_dir_all(home).expect("create temp home");
        let store = Store::open(&home.join("hub.db")).expect("open store for invalid setting seed");
        store
            .set_setting(setting_key, &bad_setting, 1_797_439_820_617)
            .expect("seed malformed setting");
        store.close_clean().expect("close seeded store");

        let (guard, info) = spawn_hub(sandbox.command(), home);
        let home_display = home.display().to_string();
        let mut sentinels = SENTINELS.all(info.token.as_str());
        sentinels.push(persistent_detail.as_str());
        sentinels.push(home_display.as_str());

        let mut request_ids = Vec::new();
        let headers = vec![host_header(&info), auth_header(&info)];
        let snapshot = http_request(info.port, "GET", "/api/snapshot", &headers, &[]);
        for sentinel in sentinels.iter().copied() {
            assert_response_has_no_secret(&snapshot, sentinel, "/api/snapshot");
        }
        let snapshot_body = snapshot.body_text();
        for forbidden in ["hub.db", "SQL", "sqlite", "setting"] {
            assert!(
                !snapshot_body.contains(forbidden),
                "/api/snapshot: internal error leaked {forbidden:?}: {snapshot_body}"
            );
        }
        let context = format!("/api/snapshot internal error envelope for {setting_key}");
        request_ids.push(assert_sanitized_error_response(
            &snapshot,
            500,
            "internal",
            "internal error",
            &context,
        ));

        let meta = http_request(info.port, "GET", "/api/meta", &headers, &[]);
        for sentinel in sentinels.iter().copied() {
            assert_response_has_no_secret(&meta, sentinel, "/api/meta");
        }
        let meta_body = meta.body_text();
        for forbidden in ["hub.db", "SQL", "sqlite", "setting"] {
            assert!(
                !meta_body.contains(forbidden),
                "/api/meta: response leaked {forbidden:?}: {meta_body}"
            );
        }
        if setting_key == "hub_name" {
            let context = format!("/api/meta internal error envelope for {setting_key}");
            request_ids.push(assert_sanitized_error_response(
                &meta,
                500,
                "internal",
                "internal error",
                &context,
            ));
        } else {
            // Meta parses only the stored hub name; malformed role or provider
            // settings must not break the unauthenticated pre-auth probe.
            assert_eq!(
                meta.status, 200,
                "/api/meta must ignore malformed {setting_key}: {meta_body}"
            );
            assert_eq!(meta.json()["hubName"], json!("Tessik"));
        }

        wait_for_request_ids(home, &request_ids);
        assert_log_files_sanitized(
            &home.join("logs"),
            &sentinels,
            &["Authorization", "X-Api-Key"],
            "internal error logs",
        );

        drop(guard);
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
struct OwnedTcpSocket {
    proto: &'static str,
    local_port: u16,
    local_loopback: bool,
    remote_hex: String,
    remote_port: u16,
    state: u16,
}

#[cfg(target_os = "linux")]
fn owned_socket_inodes(pid: u32) -> Vec<u64> {
    let fd_dir = PathBuf::from(format!("/proc/{pid}/fd"));
    let mut inodes = Vec::new();
    for entry in
        fs::read_dir(&fd_dir).unwrap_or_else(|err| panic!("read {}: {err}", fd_dir.display()))
    {
        let entry = entry.unwrap_or_else(|err| panic!("read fd entry: {err}"));
        let target = match fs::read_link(entry.path()) {
            Ok(target) => target,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => panic!("readlink {}: {err}", entry.path().display()),
        };
        let text = target.to_string_lossy();
        if let Some(rest) = text.strip_prefix("socket:[")
            && let Some(number) = rest.strip_suffix(']')
        {
            let inode: u64 = number
                .parse()
                .unwrap_or_else(|err| panic!("parse socket inode {number:?}: {err}"));
            inodes.push(inode);
        }
    }
    inodes.sort_unstable();
    inodes.dedup();
    inodes
}

#[cfg(target_os = "linux")]
fn parse_proc_ipv4(hex: &str) -> Option<[u8; 4]> {
    if hex.len() != 8 {
        return None;
    }
    let word = u32::from_str_radix(hex, 16).ok()?;
    Some(word.to_le_bytes())
}

#[cfg(target_os = "linux")]
fn parse_proc_ipv6(hex: &str) -> Option<[u8; 16]> {
    if hex.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 16];
    for index in 0..4 {
        let slice = &hex[index * 8..(index + 1) * 8];
        let word = u32::from_str_radix(slice, 16).ok()?;
        bytes[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    Some(bytes)
}

#[cfg(target_os = "linux")]
fn is_loopback_address(proto: &str, hex: &str) -> bool {
    if proto == "tcp" {
        parse_proc_ipv4(hex).is_some_and(|bytes| bytes[0] == 127)
    } else {
        parse_proc_ipv6(hex)
            .is_some_and(|bytes| bytes[..15].iter().all(|byte| *byte == 0) && bytes[15] == 1)
    }
}

#[cfg(target_os = "linux")]
fn is_unspecified_address(proto: &str, hex: &str) -> bool {
    if proto == "tcp" {
        parse_proc_ipv4(hex).is_some_and(|bytes| bytes == [0, 0, 0, 0])
    } else {
        parse_proc_ipv6(hex).is_some_and(|bytes| bytes.iter().all(|byte| *byte == 0))
    }
}

#[cfg(target_os = "linux")]
fn parse_owned_tcp_table(
    pid: u32,
    proto: &'static str,
    table: &str,
    owned: &[u64],
) -> Vec<OwnedTcpSocket> {
    let path = format!("/proc/{pid}/net/{table}");
    let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {path}: {err}"));
    let mut sockets = Vec::new();
    for (line_index, line) in text.lines().enumerate() {
        if line_index == 0 || line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let inode: u64 = match fields[9].parse() {
            Ok(inode) => inode,
            Err(_) => continue,
        };
        if !owned.contains(&inode) {
            continue;
        }
        let (local_hex, local_port_hex) = fields[1]
            .split_once(':')
            .unwrap_or_else(|| panic!("malformed local address in {path}: {line:?}"));
        let (remote_hex, remote_port_hex) = fields[2]
            .split_once(':')
            .unwrap_or_else(|| panic!("malformed remote address in {path}: {line:?}"));
        let state = u16::from_str_radix(fields[3], 16)
            .unwrap_or_else(|err| panic!("invalid state in {path}: {line:?}: {err}"));
        let local_port = u16::from_str_radix(local_port_hex, 16)
            .unwrap_or_else(|err| panic!("invalid local port in {path}: {line:?}: {err}"));
        let remote_port = u16::from_str_radix(remote_port_hex, 16)
            .unwrap_or_else(|err| panic!("invalid remote port in {path}: {line:?}: {err}"));
        sockets.push(OwnedTcpSocket {
            proto,
            local_port,
            local_loopback: is_loopback_address(proto, local_hex),
            remote_hex: remote_hex.to_string(),
            remote_port,
            state,
        });
    }
    sockets
}

#[cfg(target_os = "linux")]
fn check_only_loopback_listener(pid: u32, expected_port: u16) -> Result<(), String> {
    let owned = owned_socket_inodes(pid);
    let mut sockets = parse_owned_tcp_table(pid, "tcp", "tcp", &owned);
    sockets.extend(parse_owned_tcp_table(pid, "tcp6", "tcp6", &owned));

    if sockets.is_empty() {
        return Err("Hub has no owned TCP listening socket".to_string());
    }
    if sockets.len() != 1 {
        return Err(format!(
            "Hub owns unexpected TCP sockets while idle: {sockets:?}"
        ));
    }
    let socket = &sockets[0];
    if socket.state != 0x0A {
        return Err(format!(
            "Hub TCP socket is not LISTEN while idle: {socket:?}"
        ));
    }
    if !socket.local_loopback {
        return Err(format!(
            "Hub TCP listener is not on a loopback address: {socket:?}"
        ));
    }
    if socket.local_port != expected_port {
        return Err(format!(
            "Hub listener port {} does not match expected {expected_port}: {socket:?}",
            socket.local_port
        ));
    }
    if socket.remote_port != 0 || !is_unspecified_address(socket.proto, &socket.remote_hex) {
        return Err(format!(
            "Hub listener has a remote endpoint while idle: {socket:?}"
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn no_background_egress_linux() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let pid = guard.pid();

    // Allow the startup serving probe's transient accepted socket to close,
    // then require the listener-only state to remain stable during an idle
    // observation window without making any test HTTP requests.
    let settle_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match check_only_loopback_listener(pid, info.port) {
            Ok(()) => break,
            Err(error) => {
                if Instant::now() >= settle_deadline {
                    panic!("Hub never settled to a single loopback listener: {error}");
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }

    let observe_deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < observe_deadline {
        std::thread::sleep(Duration::from_millis(50));
        if let Err(error) = check_only_loopback_listener(pid, info.port) {
            panic!("Hub opened an unexpected TCP socket while idle: {error}");
        }
    }
}
