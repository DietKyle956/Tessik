//! Real-binary integration test for the command flow and restart survival.
//!
//! Spawns the compiled `tessik-hub` binary against an isolated temporary
//! `TESSIK_HOME` and talks to it over raw loopback TCP using exact wire JSON.

use std::collections::BTreeMap;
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
use tessik_contract::{
    ActorKind, AutonomyLevel, ClearRoleOverride, Command as HubCommand, CommandRequest,
    CommandResponse, CommandResult, EVENT_HUB_NAME_SET, EVENT_MODEL_ROLE_CHANGED,
    EVENT_PROJECT_CREATED, ErrorCode, ErrorEnvelope, Event, EventActor, EventPayload, EventRefs,
    EventsResponse, HubNameSet, MetaResponse, ModelRole, ModelRoleAssignments, ModelRoleOverrides,
    PROTOCOL_VERSION, ProjectKind, Provider, ProviderStatus, ProviderVerification, RoleAssignment,
    RoleOverrideCleared, RoleOverrideSet, Sequence, SetRoleOverride, Settings, Snapshot,
    ThinkingLevel,
};

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

const COMMAND_ID_A: &str = "0190d8f0-0000-7000-8000-00000000000a";
const COMMAND_ID_B: &str = "0190d8f0-0000-7000-8000-00000000000b";
const COMMAND_ID_C: &str = "0190d8f0-0000-7000-8000-00000000000c";

const COMMAND_A_STUDIO_BODY: &str = r#"{"commandId":"0190d8f0-0000-7000-8000-00000000000a","command":{"type":"set_hub_name","content":{"hubName":"Studio"}}}"#;
const COMMAND_A_OTHER_BODY: &str = r#"{"commandId":"0190d8f0-0000-7000-8000-00000000000a","command":{"type":"set_hub_name","content":{"hubName":"Other"}}}"#;
const COMMAND_B_BLANK_BODY: &str = r#"{"commandId":"0190d8f0-0000-7000-8000-00000000000b","command":{"type":"set_hub_name","content":{"hubName":"   "}}}"#;
const COMMAND_B_FINAL_BODY: &str = r#"{"commandId":"0190d8f0-0000-7000-8000-00000000000b","command":{"type":"set_hub_name","content":{"hubName":"Final"}}}"#;
const COMMAND_C_THIRD_BODY: &str = r#"{"commandId":"0190d8f0-0000-7000-8000-00000000000c","command":{"type":"set_hub_name","content":{"hubName":"Third"}}}"#;
const COMMAND_D_UNAUTH_BODY: &str = r#"{"commandId":"0190d8f0-0000-7000-8000-00000000000d","command":{"type":"set_hub_name","content":{"hubName":"Injected"}}}"#;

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

fn assert_uuid_shape(value: &str) {
    assert_eq!(value.len(), 36, "recordId must be a UUID string: {value}");
    assert!(
        value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-'),
        "recordId must be hex and hyphens: {value}"
    );
    assert_eq!(
        value.bytes().filter(|byte| *byte == b'-').count(),
        4,
        "recordId must have four hyphens: {value}"
    );
}

fn assert_valid_rfc3339_utc(value: &str) {
    let bytes = value.as_bytes();
    assert!(
        bytes.len() >= 20,
        "createdAt is too short for RFC3339: {value:?}"
    );
    let expected_separators = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    for (index, expected) in expected_separators {
        assert_eq!(
            bytes[index], expected,
            "createdAt has wrong separator at byte {index}: {value:?}"
        );
    }
    for range in [0..4, 5..7, 8..10, 11..13, 14..16, 17..19] {
        assert!(
            bytes[range.clone()]
                .iter()
                .all(|byte| byte.is_ascii_digit()),
            "createdAt has non-digit in bytes {range:?}: {value:?}"
        );
    }
    let year: u32 = value[0..4].parse().expect("parse year");
    let month: u32 = value[5..7].parse().expect("parse month");
    let day: u32 = value[8..10].parse().expect("parse day");
    let hour: u32 = value[11..13].parse().expect("parse hour");
    let minute: u32 = value[14..16].parse().expect("parse minute");
    let second: u32 = value[17..19].parse().expect("parse second");
    assert!(year >= 1970, "createdAt year out of range: {value:?}");
    assert!(
        (1..=12).contains(&month),
        "createdAt month out of range: {value:?}"
    );
    assert!(
        (1..=31).contains(&day),
        "createdAt day out of range: {value:?}"
    );
    assert!(hour <= 23, "createdAt hour out of range: {value:?}");
    assert!(minute <= 59, "createdAt minute out of range: {value:?}");
    assert!(second <= 59, "createdAt second out of range: {value:?}");

    let rest = &value[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction
            .strip_suffix('Z')
            .unwrap_or_else(|| panic!("createdAt must be UTC with trailing Z: {value:?}"));
        assert!(
            (1..=9).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit()),
            "createdAt has invalid fractional seconds: {value:?}"
        );
    } else {
        assert_eq!(
            rest, "Z",
            "createdAt must be UTC with trailing Z: {value:?}"
        );
    }
}

fn assert_meta(info: &HubInfo, expected_hub_name: &str) -> MetaResponse {
    let response = http_request(info.port, "GET", "/api/meta", &[host_header(info)], &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/meta, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);

    let raw = response.json();
    assert_keys(&raw, &["hubName", "protocolVersion"]);
    assert_eq!(
        raw,
        json!({
            "hubName": expected_hub_name,
            "protocolVersion": PROTOCOL_VERSION,
        }),
        "unexpected /api/meta body: {}",
        response.body_text()
    );
    let meta: MetaResponse =
        serde_json::from_slice(&response.body).expect("MetaResponse contract decode");
    assert_eq!(
        meta,
        MetaResponse {
            hub_name: expected_hub_name.to_string(),
            protocol_version: PROTOCOL_VERSION.to_string(),
        }
    );
    meta
}

fn default_settings(hub_name: Option<&str>) -> Settings {
    Settings {
        hub_name: hub_name.map(str::to_string),
        model_roles: Some(ModelRoleAssignments {
            mind: RoleAssignment {
                provider: Provider::Deepseek,
                model_id: "deepseek-v4-flash".to_string(),
                thinking_level: Some(ThinkingLevel::High),
            },
            drone: RoleAssignment {
                provider: Provider::Deepseek,
                model_id: "deepseek-v4-flash".to_string(),
                thinking_level: Some(ThinkingLevel::High),
            },
            special_circumstances: RoleAssignment {
                provider: Provider::Zai,
                model_id: "glm-5.3-flashx".to_string(),
                thinking_level: Some(ThinkingLevel::High),
            },
        }),
        model_role_overrides: ModelRoleOverrides::default(),
        provider_status: vec![
            ProviderStatus {
                provider: Provider::Deepseek,
                configured: false,
                verification: ProviderVerification::Unverified,
            },
            ProviderStatus {
                provider: Provider::Zai,
                configured: false,
                verification: ProviderVerification::Unverified,
            },
        ],
    }
}

fn default_settings_json(hub_name: Option<&str>) -> Value {
    let mut value = json!({
        "modelRoleOverrides": {},
        "modelRoles": {
            "drone": {"modelId": "deepseek-v4-flash", "provider": "deepseek", "thinkingLevel": "high"},
            "mind": {"modelId": "deepseek-v4-flash", "provider": "deepseek", "thinkingLevel": "high"},
            "specialCircumstances": {"modelId": "glm-5.3-flashx", "provider": "zai", "thinkingLevel": "high"}
        },
        "providerStatus": [
            {"configured": false, "provider": "deepseek", "verification": "unverified"},
            {"configured": false, "provider": "zai", "verification": "unverified"}
        ]
    });
    if let Some(name) = hub_name {
        value
            .as_object_mut()
            .expect("settings object")
            .insert("hubName".to_string(), json!(name));
    }
    value
}

fn assert_snapshot(
    info: &HubInfo,
    expected_hub_name: &str,
    expected_settings_hub_name: Option<&str>,
    expected_seq: u64,
    expected_record_id: Option<&str>,
) -> Snapshot {
    let response = http_request(info.port, "GET", "/api/snapshot", &base_headers(info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/snapshot, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);

    let raw = response.json();
    assert_keys(
        &raw,
        &[
            "cards",
            "devices",
            "drones",
            "hubName",
            "projects",
            "protocolVersion",
            "recordId",
            "seq",
            "sessions",
            "settings",
            "standingDirections",
            "tasks",
        ],
    );
    assert_eq!(raw["hubName"], json!(expected_hub_name));
    assert_eq!(raw["seq"], json!(expected_seq));
    assert_eq!(raw["protocolVersion"], json!(PROTOCOL_VERSION));
    assert_eq!(
        raw["settings"],
        default_settings_json(expected_settings_hub_name)
    );
    assert_eq!(raw["cards"], json!([]));
    assert_eq!(raw["devices"], json!([]));
    assert_eq!(raw["drones"], json!([]));
    // Every snapshot carries exactly the seeded Personal Project (ADR 0012);
    // these tests issue no project commands, so nothing else may appear.
    let raw_projects = raw["projects"].as_array().expect("projects array");
    assert_eq!(raw_projects.len(), 1);
    assert_eq!(raw_projects[0]["key"], json!("PERSONAL"));
    assert_eq!(raw_projects[0]["name"], json!("Personal"));
    assert_eq!(raw_projects[0]["kind"], json!("personal"));
    assert_eq!(raw_projects[0]["autonomy"], json!("local_merge"));
    assert_eq!(raw_projects[0]["defaultRepoId"], Value::Null);
    assert_eq!(raw_projects[0]["curvedBaseUrl"], Value::Null);
    assert_eq!(raw_projects[0]["curvedProjectKey"], Value::Null);
    assert_valid_rfc3339_utc(
        raw_projects[0]["createdAt"]
            .as_str()
            .expect("project createdAt must be a string"),
    );
    assert_valid_rfc3339_utc(
        raw_projects[0]["updatedAt"]
            .as_str()
            .expect("project updatedAt must be a string"),
    );
    assert_eq!(raw["sessions"], json!([]));
    assert_eq!(raw["standingDirections"], json!([]));
    assert_eq!(raw["tasks"], json!([]));

    let snapshot: Snapshot =
        serde_json::from_slice(&response.body).expect("Snapshot contract decode");
    assert_eq!(snapshot.protocol_version, PROTOCOL_VERSION);
    assert_eq!(snapshot.hub_name, expected_hub_name);
    assert_eq!(
        snapshot.seq,
        Sequence::try_from(expected_seq).expect("expected seq fits U53")
    );
    assert_eq!(
        snapshot.settings,
        default_settings(expected_settings_hub_name)
    );
    assert_uuid_shape(&snapshot.record_id);
    if let Some(record_id) = expected_record_id {
        assert_eq!(snapshot.record_id, record_id);
    }
    assert!(snapshot.cards.is_empty());
    assert!(snapshot.devices.is_empty());
    assert!(snapshot.drones.is_empty());
    assert_eq!(snapshot.projects.len(), 1);
    let personal = &snapshot.projects[0];
    assert_eq!(personal.key, "PERSONAL");
    assert_eq!(personal.name, "Personal");
    assert_eq!(personal.kind, ProjectKind::Personal);
    assert_eq!(personal.autonomy, AutonomyLevel::LocalMerge);
    assert_eq!(personal.default_repo_id, None);
    assert_eq!(personal.curved_base_url, None);
    assert_eq!(personal.curved_project_key, None);
    assert!(snapshot.sessions.is_empty());
    assert!(snapshot.standing_directions.is_empty());
    assert!(snapshot.tasks.is_empty());
    snapshot
}

fn assert_events(info: &HubInfo, expected: &[(u64, &str)]) {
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
        "expected 200 from /api/events?afterSeq=0, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);

    let raw = response.json();
    assert_keys(&raw, &["events"]);
    let raw_events = raw["events"].as_array().expect("events array");
    assert_eq!(
        raw_events.len(),
        expected.len() + 1,
        "unexpected events payload: {}",
        response.body_text()
    );

    let page: EventsResponse =
        serde_json::from_slice(&response.body).expect("EventsResponse contract decode");
    assert_eq!(page.events.len(), expected.len() + 1);

    // Index 0 is always the startup personal-project seed event; its project
    // id is generated, so only its safe facts are asserted here.
    let seed_event = &raw_events[0];
    assert_keys(
        seed_event,
        &["actor", "createdAt", "payload", "refs", "seq", "type"],
    );
    assert_eq!(seed_event["seq"], json!(1));
    assert_eq!(seed_event["type"], json!(EVENT_PROJECT_CREATED));
    assert_eq!(seed_event["actor"], json!({ "kind": "host" }));
    assert!(
        seed_event["refs"]["projectId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    assert_eq!(
        seed_event["payload"],
        json!({
            "key": "PERSONAL",
            "name": "Personal",
            "kind": "personal",
            "autonomy": "local_merge",
        })
    );
    assert_valid_rfc3339_utc(
        seed_event["createdAt"]
            .as_str()
            .expect("createdAt must be a string"),
    );

    for (offset, (expected_seq, expected_name)) in expected.iter().enumerate() {
        let index = offset + 1;
        let raw_event = &raw_events[index];
        assert_keys(
            raw_event,
            &["actor", "createdAt", "payload", "refs", "seq", "type"],
        );
        assert_eq!(raw_event["seq"], json!(expected_seq));
        assert_eq!(raw_event["type"], json!(EVENT_HUB_NAME_SET));
        assert_eq!(raw_event["actor"], json!({ "kind": "host" }));
        assert_eq!(
            raw_event["refs"],
            json!({
                "projectId": null,
                "taskId": null,
                "droneId": null,
                "cardId": null,
                "sessionId": null,
            })
        );
        assert_eq!(raw_event["payload"], json!({ "hubName": expected_name }));
        let created_at = raw_event["createdAt"]
            .as_str()
            .expect("createdAt must be a string");
        assert_valid_rfc3339_utc(created_at);

        let expected_event = Event {
            seq: Sequence::try_from(*expected_seq).expect("event seq fits U53"),
            event_type: EVENT_HUB_NAME_SET.to_string(),
            actor: EventActor {
                kind: ActorKind::Host,
            },
            created_at: created_at.to_string(),
            refs: EventRefs::default(),
            payload: EventPayload::from_hub_name_set(&HubNameSet {
                hub_name: (*expected_name).to_string(),
            }),
        };
        assert_eq!(
            page.events[index], expected_event,
            "unexpected typed event at index {index}"
        );
    }
}

fn command_body(command_id: &str, command: HubCommand) -> String {
    serde_json::to_string(&CommandRequest {
        command_id: command_id.to_string(),
        command,
    })
    .expect("encode CommandRequest")
}

fn settings_with_overrides(hub_name: Option<&str>, overrides: ModelRoleOverrides) -> Settings {
    let mut settings = default_settings(hub_name);
    let defaults = settings.model_roles.clone().expect("default roles");
    settings.model_role_overrides = overrides.clone();
    settings.model_roles = Some(ModelRoleAssignments {
        mind: overrides.mind.clone().unwrap_or(defaults.mind),
        drone: overrides.drone.clone().unwrap_or(defaults.drone),
        special_circumstances: overrides
            .special_circumstances
            .clone()
            .unwrap_or(defaults.special_circumstances),
    });
    settings
}

fn snapshot_response(info: &HubInfo) -> (Value, Snapshot) {
    let response = http_request(info.port, "GET", "/api/snapshot", &base_headers(info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/snapshot, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    let raw = response.json();
    let snapshot: Snapshot =
        serde_json::from_slice(&response.body).expect("Snapshot contract decode");
    (raw, snapshot)
}

fn events_page(info: &HubInfo) -> (Value, EventsResponse) {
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
        "expected 200 from /api/events?afterSeq=0, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    let raw = response.json();
    let page: EventsResponse =
        serde_json::from_slice(&response.body).expect("EventsResponse contract decode");
    (raw, page)
}

fn assert_role_changed_event(
    raw_events: &[Value],
    page: &EventsResponse,
    index: usize,
    expected_seq: u64,
    expected_payload: Value,
) {
    let raw_event = &raw_events[index];
    assert_keys(
        raw_event,
        &["actor", "createdAt", "payload", "refs", "seq", "type"],
    );
    assert_eq!(raw_event["seq"], json!(expected_seq));
    assert_eq!(raw_event["type"], json!(EVENT_MODEL_ROLE_CHANGED));
    assert_eq!(raw_event["actor"], json!({ "kind": "host" }));
    assert_eq!(
        raw_event["refs"],
        json!({
            "projectId": null,
            "taskId": null,
            "droneId": null,
            "cardId": null,
            "sessionId": null,
        })
    );
    assert_eq!(raw_event["payload"], expected_payload);
    let created_at = raw_event["createdAt"]
        .as_str()
        .expect("createdAt must be a string");
    assert_valid_rfc3339_utc(created_at);

    let mut fields = BTreeMap::new();
    for (key, value) in expected_payload
        .as_object()
        .expect("expected payload object")
    {
        fields.insert(key.clone(), value.clone());
    }
    let expected_event = Event {
        seq: Sequence::try_from(expected_seq).expect("event seq fits U53"),
        event_type: EVENT_MODEL_ROLE_CHANGED.to_string(),
        actor: EventActor {
            kind: ActorKind::Host,
        },
        created_at: created_at.to_string(),
        refs: EventRefs::default(),
        payload: EventPayload::from_fields(fields),
    };
    assert_eq!(
        page.events[index], expected_event,
        "unexpected typed role event at index {index}"
    );
}

fn assert_role_override_set_response(
    response: &HttpResponse,
    command_id: &str,
    role: ModelRole,
    assignment: &RoleAssignment,
    token: &str,
) -> CommandResponse {
    assert_eq!(
        response.status,
        200,
        "expected 200 from role override set, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(token);
    let raw = response.json();
    assert_keys(&raw, &["commandId", "result"]);
    assert_eq!(raw["commandId"], json!(command_id));
    assert_eq!(raw["result"]["type"], json!("role_override_set"));
    let decoded: CommandResponse =
        serde_json::from_slice(&response.body).expect("CommandResponse contract decode");
    let expected = CommandResponse {
        command_id: command_id.to_string(),
        result: CommandResult::RoleOverrideSet(RoleOverrideSet {
            role,
            assignment: assignment.clone(),
        }),
    };
    assert_eq!(decoded, expected);
    decoded
}

fn assert_role_override_cleared_response(
    response: &HttpResponse,
    command_id: &str,
    role: ModelRole,
    token: &str,
) -> CommandResponse {
    assert_eq!(
        response.status,
        200,
        "expected 200 from role override clear, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(token);
    let raw = response.json();
    assert_keys(&raw, &["commandId", "result"]);
    assert_eq!(raw["commandId"], json!(command_id));
    assert_eq!(raw["result"]["type"], json!("role_override_cleared"));
    let decoded: CommandResponse =
        serde_json::from_slice(&response.body).expect("CommandResponse contract decode");
    let expected = CommandResponse {
        command_id: command_id.to_string(),
        result: CommandResult::RoleOverrideCleared(RoleOverrideCleared { role }),
    };
    assert_eq!(decoded, expected);
    decoded
}

fn post_command(info: &HubInfo, authenticated: bool, body: &str) -> HttpResponse {
    let headers = if authenticated {
        json_headers(info)
    } else {
        vec![
            host_header(info),
            header("Content-Type", "application/json"),
        ]
    };
    http_request(
        info.port,
        "POST",
        "/api/commands",
        &headers,
        body.as_bytes(),
    )
}

fn assert_command_success(
    response: &HttpResponse,
    command_id: &str,
    expected_hub_name: &str,
    token: &str,
) -> CommandResponse {
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/commands, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(token);

    let raw = response.json();
    assert_keys(&raw, &["commandId", "result"]);
    assert_eq!(raw["commandId"], json!(command_id));
    assert_keys(&raw["result"], &["content", "type"]);
    assert_eq!(raw["result"]["type"], json!("hub_name_set"));
    assert_keys(&raw["result"]["content"], &["hubName"]);
    assert_eq!(
        raw["result"]["content"]["hubName"],
        json!(expected_hub_name)
    );
    assert_eq!(
        raw,
        json!({
            "commandId": command_id,
            "result": {
                "type": "hub_name_set",
                "content": { "hubName": expected_hub_name },
            },
        }),
        "unexpected command response body: {}",
        response.body_text()
    );

    let decoded: CommandResponse =
        serde_json::from_slice(&response.body).expect("CommandResponse contract decode");
    let expected = CommandResponse {
        command_id: command_id.to_string(),
        result: CommandResult::HubNameSet(HubNameSet {
            hub_name: expected_hub_name.to_string(),
        }),
    };
    assert_eq!(decoded, expected);
    decoded
}

fn error_code_str(code: &ErrorCode) -> &'static str {
    match code {
        ErrorCode::InvalidCommand => "invalid_command",
        ErrorCode::Unauthorized => "unauthorized",
        ErrorCode::Forbidden => "forbidden",
        ErrorCode::NotFound => "not_found",
        ErrorCode::Conflict => "conflict",
        ErrorCode::ProtocolIncompatible => "protocol_incompatible",
        ErrorCode::RateLimited => "rate_limited",
        ErrorCode::UnsupportedTopic => "unsupported_topic",
        ErrorCode::SubscriptionLimit => "subscription_limit",
        ErrorCode::RangeNotSatisfiable => "range_not_satisfiable",
        ErrorCode::Internal => "internal",
        ErrorCode::RuntimeUnavailable => "runtime_unavailable",
        ErrorCode::KeychainUnavailable => "keychain_unavailable",
        ErrorCode::KeychainFailure => "keychain_failure",
        ErrorCode::PersonalProjectLocked => "personal_project_locked",
        ErrorCode::MissingBranch => "missing_branch",
    }
}

fn assert_error(response: &HttpResponse, status: u16, code: ErrorCode, message: &str, token: &str) {
    assert_eq!(
        response.status,
        status,
        "expected status {status}, body: {}",
        response.body_text()
    );
    let value = response.json();
    assert_keys(&value, &["error"]);
    assert_keys(
        &value["error"],
        &["code", "message", "requestId", "retryable"],
    );
    assert_eq!(
        value["error"]["code"],
        json!(error_code_str(&code)),
        "unexpected error envelope: {}",
        response.body_text()
    );
    assert_eq!(
        value["error"]["message"],
        json!(message),
        "unexpected error envelope: {}",
        response.body_text()
    );
    assert_eq!(
        value["error"]["retryable"],
        json!(false),
        "unexpected error envelope: {}",
        response.body_text()
    );
    let request_id = value["error"]["requestId"]
        .as_str()
        .unwrap_or_else(|| panic!("missing requestId: {}", response.body_text()));
    assert!(!request_id.is_empty(), "requestId must be non-empty");
    let envelope: ErrorEnvelope =
        serde_json::from_slice(&response.body).expect("ErrorEnvelope contract decode");
    assert_eq!(envelope.error.code, code);
    assert_eq!(envelope.error.message, message);
    assert_eq!(envelope.error.request_id.as_deref(), Some(request_id));
    assert!(!envelope.error.retryable);
    response.assert_safe_headers();
    response.assert_no_secret(token);
}

fn assert_conflict_error(response: &HttpResponse, token: &str) {
    assert_eq!(
        response.status,
        409,
        "expected 409, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(token);

    let value = response.json();
    assert_keys(&value, &["error"]);
    assert_keys(
        &value["error"],
        &["code", "message", "requestId", "retryable"],
    );
    assert_eq!(value["error"]["code"], json!("conflict"));
    assert_eq!(value["error"]["retryable"], json!(false));
    let message = value["error"]["message"]
        .as_str()
        .expect("conflict message must be a string");
    assert!(!message.is_empty(), "conflict message must not be empty");
    assert!(!message.contains(token), "conflict message leaked token");
    assert!(
        !message.contains("Other"),
        "conflict message must not echo the conflicting payload: {message}"
    );
    let request_id = value["error"]["requestId"]
        .as_str()
        .expect("conflict requestId must be a string");
    assert!(
        !request_id.is_empty(),
        "conflict requestId must be non-empty"
    );

    let envelope: ErrorEnvelope =
        serde_json::from_slice(&response.body).expect("ErrorEnvelope contract decode");
    assert_eq!(envelope.error.code, ErrorCode::Conflict);
    assert_eq!(envelope.error.message, message);
    assert_eq!(envelope.error.request_id.as_deref(), Some(request_id));
    assert!(!envelope.error.retryable);
}

#[test]
fn command_flow_and_restart_survival() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    // The command wire shapes match the contract fixtures exactly.
    assert_eq!(
        serde_json::to_string(&CommandRequest {
            command_id: COMMAND_ID_A.to_string(),
            command: HubCommand::SetHubName(HubNameSet {
                hub_name: "Studio".to_string(),
            }),
        })
        .expect("CommandRequest encodes"),
        COMMAND_A_STUDIO_BODY
    );

    // 1. Fresh Hub reads and the first authenticated command.
    assert_meta(&info, "Tessik");
    let initial = assert_snapshot(&info, "Tessik", None, 1, None);
    let record_id = initial.record_id.clone();

    let mutate = post_command(&info, true, COMMAND_A_STUDIO_BODY);
    assert_command_success(&mutate, COMMAND_ID_A, "Studio", &info.token);

    // 2. State, meta, and the event stream reflect the commit immediately.
    assert_meta(&info, "Studio");
    assert_snapshot(&info, "Studio", Some("Studio"), 2, Some(&record_id));
    assert_events(&info, &[(2, "Studio")]);

    // 3. Replaying the same commandId with the same payload returns the
    // stored result and writes nothing.
    let replay = post_command(&info, true, COMMAND_A_STUDIO_BODY);
    let replay_body = assert_command_success(&replay, COMMAND_ID_A, "Studio", &info.token);
    assert_eq!(
        replay_body,
        CommandResponse {
            command_id: COMMAND_ID_A.to_string(),
            result: CommandResult::HubNameSet(HubNameSet {
                hub_name: "Studio".to_string(),
            }),
        }
    );
    assert_eq!(
        replay.json(),
        mutate.json(),
        "replay must return the identical stored result"
    );
    assert_snapshot(&info, "Studio", Some("Studio"), 2, Some(&record_id));
    assert_events(&info, &[(2, "Studio")]);

    // 4. Reusing the commandId with a different payload is a conflict and
    // leaves state and events untouched.
    let conflict = post_command(&info, true, COMMAND_A_OTHER_BODY);
    assert_conflict_error(&conflict, &info.token);
    assert_snapshot(&info, "Studio", Some("Studio"), 2, Some(&record_id));
    assert_events(&info, &[(2, "Studio")]);

    // 5. A validation failure writes no receipt, state, or event, so the same
    // commandId can still be used with a valid payload.
    let blank = post_command(&info, true, COMMAND_B_BLANK_BODY);
    assert_error(
        &blank,
        400,
        ErrorCode::InvalidCommand,
        "hub name must not be empty",
        &info.token,
    );
    assert_snapshot(&info, "Studio", Some("Studio"), 2, Some(&record_id));
    assert_events(&info, &[(2, "Studio")]);

    let final_cmd = post_command(&info, true, COMMAND_B_FINAL_BODY);
    assert_command_success(&final_cmd, COMMAND_ID_B, "Final", &info.token);
    assert_meta(&info, "Final");
    assert_snapshot(&info, "Final", Some("Final"), 3, Some(&record_id));
    assert_events(&info, &[(2, "Studio"), (3, "Final")]);

    // 6. Unauthenticated mutations are refused and write nothing.
    let unauthorized = post_command(&info, false, COMMAND_D_UNAUTH_BODY);
    assert_error(
        &unauthorized,
        401,
        ErrorCode::Unauthorized,
        "unauthorized",
        &info.token,
    );
    assert_snapshot(&info, "Final", Some("Final"), 3, Some(&record_id));
    assert_events(&info, &[(2, "Studio"), (3, "Final")]);

    // 7. Restart survival across a clean SIGTERM and a fresh token.
    let previous_token = info.token.clone();
    let output = shutdown_process(guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "expected clean exit 0 on SIGTERM, stderr: {}",
        output.stderr_str()
    );

    let (restarted_guard, restarted) = spawn_hub(sandbox.command(), &sandbox.home);
    assert_ne!(
        restarted.token, previous_token,
        "restart must rotate hub.json token"
    );

    assert_meta(&restarted, "Final");
    assert_snapshot(&restarted, "Final", Some("Final"), 3, Some(&record_id));
    assert_events(&restarted, &[(2, "Studio"), (3, "Final")]);

    let replay_a = post_command(&restarted, true, COMMAND_A_STUDIO_BODY);
    assert_command_success(&replay_a, COMMAND_ID_A, "Studio", &restarted.token);
    assert_snapshot(&restarted, "Final", Some("Final"), 3, Some(&record_id));
    assert_events(&restarted, &[(2, "Studio"), (3, "Final")]);

    let replay_b = post_command(&restarted, true, COMMAND_B_FINAL_BODY);
    assert_command_success(&replay_b, COMMAND_ID_B, "Final", &restarted.token);
    assert_snapshot(&restarted, "Final", Some("Final"), 3, Some(&record_id));
    assert_events(&restarted, &[(2, "Studio"), (3, "Final")]);

    let third = post_command(&restarted, true, COMMAND_C_THIRD_BODY);
    assert_command_success(&third, COMMAND_ID_C, "Third", &restarted.token);
    assert_meta(&restarted, "Third");
    assert_snapshot(&restarted, "Third", Some("Third"), 4, Some(&record_id));
    assert_events(&restarted, &[(2, "Studio"), (3, "Final"), (4, "Third")]);

    let output = shutdown_process(restarted_guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "expected clean exit 0 on final SIGTERM, stderr: {}",
        output.stderr_str()
    );
}

fn role_test_command_id(n: u64) -> String {
    format!("0190d8f0-0000-7000-8000-{n:012x}")
}

fn assert_role_snapshot(
    info: &HubInfo,
    expected_seq: u64,
    record_id: &str,
    overrides: ModelRoleOverrides,
    expected_overrides_json: Value,
    expected_roles_json: Value,
) -> Snapshot {
    let (raw, snapshot) = snapshot_response(info);
    assert_eq!(raw["seq"], json!(expected_seq));
    assert_eq!(raw["recordId"], json!(record_id));
    assert_eq!(raw["hubName"], json!("Tessik"));
    assert_keys(
        &raw["settings"],
        &["modelRoleOverrides", "modelRoles", "providerStatus"],
    );
    assert_eq!(
        raw["settings"]["modelRoleOverrides"],
        expected_overrides_json
    );
    assert_eq!(raw["settings"]["modelRoles"], expected_roles_json);
    assert_eq!(
        raw["settings"]["providerStatus"],
        json!([
            {"configured": false, "provider": "deepseek", "verification": "unverified"},
            {"configured": false, "provider": "zai", "verification": "unverified"}
        ]),
        "role overrides must not change provider status"
    );
    assert_eq!(snapshot.settings, settings_with_overrides(None, overrides));
    assert_eq!(
        snapshot.seq,
        Sequence::try_from(expected_seq).expect("seq fits")
    );
    snapshot
}

#[test]
fn role_override_commands_round_trip_project_and_survive_restart() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    assert_meta(&info, "Tessik");
    let initial = assert_snapshot(&info, "Tessik", None, 1, None);
    let record_id = initial.record_id.clone();

    let mind_id = role_test_command_id(0x101);
    let drone_id = role_test_command_id(0x102);
    let clear_mind_id = role_test_command_id(0x103);
    let clear_drone_id = role_test_command_id(0x104);
    let clear_special_id = role_test_command_id(0x105);
    let mind_override = RoleAssignment {
        provider: Provider::Zai,
        model_id: "glm-5.3-flashx".to_string(),
        thinking_level: Some(ThinkingLevel::High),
    };
    let drone_override = RoleAssignment {
        provider: Provider::Deepseek,
        model_id: "deepseek-v4-flash-preview".to_string(),
        thinking_level: Some(ThinkingLevel::Xhigh),
    };

    // 1. Provider-only set re-pins to the provider default model and `high`.
    let set_mind_body = command_body(
        &mind_id,
        HubCommand::SetRoleOverride(SetRoleOverride {
            role: "mind".to_string(),
            provider: "zai".to_string(),
            model_id: None,
            thinking_level: None,
        }),
    );
    let set_mind_response = post_command(&info, true, &set_mind_body);
    let set_mind_decoded = assert_role_override_set_response(
        &set_mind_response,
        &mind_id,
        ModelRole::Mind,
        &mind_override,
        &info.token,
    );

    let mind_overrides = ModelRoleOverrides {
        mind: Some(mind_override.clone()),
        ..Default::default()
    };
    assert_role_snapshot(
        &info,
        2,
        &record_id,
        mind_overrides.clone(),
        json!({
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "high",
            },
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            },
            "specialCircumstances": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
    );
    let (raw_events, page) = events_page(&info);
    assert_eq!(page.events.len(), 2);
    assert_role_changed_event(
        raw_events["events"].as_array().expect("events array"),
        &page,
        1,
        2,
        json!({
            "role": "mind",
            "provider": "zai",
            "modelId": "glm-5.3-flashx",
            "thinkingLevel": "high",
        }),
    );

    // 2. Replay returns the stored result and emits no second event.
    let replay_mind = post_command(&info, true, &set_mind_body);
    let replay_decoded = assert_role_override_set_response(
        &replay_mind,
        &mind_id,
        ModelRole::Mind,
        &mind_override,
        &info.token,
    );
    assert_eq!(replay_decoded, set_mind_decoded);
    assert_role_snapshot(
        &info,
        2,
        &record_id,
        mind_overrides.clone(),
        json!({
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "high",
            },
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            },
            "specialCircumstances": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
    );
    let (_, page) = events_page(&info);
    assert_eq!(page.events.len(), 2);

    // 3. Reusing the command id with a different payload conflicts without writes.
    let conflict_body = command_body(
        &mind_id,
        HubCommand::SetRoleOverride(SetRoleOverride {
            role: "mind".to_string(),
            provider: "deepseek".to_string(),
            model_id: None,
            thinking_level: None,
        }),
    );
    let conflict = post_command(&info, true, &conflict_body);
    assert_conflict_error(&conflict, &info.token);
    assert_role_snapshot(
        &info,
        2,
        &record_id,
        mind_overrides.clone(),
        json!({
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "high",
            },
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            },
            "specialCircumstances": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
    );
    let (_, page) = events_page(&info);
    assert_eq!(page.events.len(), 2);

    // 4. Explicit model id and thinking level are accepted for another role.
    let set_drone_body = command_body(
        &drone_id,
        HubCommand::SetRoleOverride(SetRoleOverride {
            role: "drone".to_string(),
            provider: "deepseek".to_string(),
            model_id: Some("deepseek-v4-flash-preview".to_string()),
            thinking_level: Some("xhigh".to_string()),
        }),
    );
    let set_drone_response = post_command(&info, true, &set_drone_body);
    let set_drone_decoded = assert_role_override_set_response(
        &set_drone_response,
        &drone_id,
        ModelRole::Drone,
        &drone_override,
        &info.token,
    );
    let both_overrides = ModelRoleOverrides {
        mind: Some(mind_override.clone()),
        drone: Some(drone_override.clone()),
        special_circumstances: None,
    };
    assert_role_snapshot(
        &info,
        3,
        &record_id,
        both_overrides.clone(),
        json!({
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            },
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash-preview",
                "thinkingLevel": "xhigh",
            }
        }),
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash-preview",
                "thinkingLevel": "xhigh",
            },
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            },
            "specialCircumstances": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
    );
    let (raw_events, page) = events_page(&info);
    assert_eq!(page.events.len(), 3);
    assert_role_changed_event(
        raw_events["events"].as_array().expect("events array"),
        &page,
        2,
        3,
        json!({
            "role": "drone",
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash-preview",
            "thinkingLevel": "xhigh",
        }),
    );

    // 5. Clearing one role removes only that override and restores its default.
    let clear_mind_body = command_body(
        &clear_mind_id,
        HubCommand::ClearRoleOverride(ClearRoleOverride {
            role: "mind".to_string(),
        }),
    );
    let clear_mind_response = post_command(&info, true, &clear_mind_body);
    assert_role_override_cleared_response(
        &clear_mind_response,
        &clear_mind_id,
        ModelRole::Mind,
        &info.token,
    );
    let drone_only_overrides = ModelRoleOverrides {
        mind: None,
        drone: Some(drone_override.clone()),
        special_circumstances: None,
    };
    assert_role_snapshot(
        &info,
        4,
        &record_id,
        drone_only_overrides.clone(),
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash-preview",
                "thinkingLevel": "xhigh",
            }
        }),
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash-preview",
                "thinkingLevel": "xhigh",
            },
            "mind": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "high",
            },
            "specialCircumstances": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
    );
    let (raw_events, page) = events_page(&info);
    assert_eq!(page.events.len(), 4);
    assert_role_changed_event(
        raw_events["events"].as_array().expect("events array"),
        &page,
        3,
        4,
        json!({"role": "mind"}),
    );

    // 6. Sparse overrides and receipts survive a restart; replay stays idempotent.
    let previous_token = info.token.clone();
    let output = shutdown_process(guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "expected clean exit 0 on SIGTERM, stderr: {}",
        output.stderr_str()
    );
    let (restarted_guard, restarted) = spawn_hub(sandbox.command(), &sandbox.home);
    assert_ne!(restarted.token, previous_token);
    assert_role_snapshot(
        &restarted,
        4,
        &record_id,
        drone_only_overrides.clone(),
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash-preview",
                "thinkingLevel": "xhigh",
            }
        }),
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash-preview",
                "thinkingLevel": "xhigh",
            },
            "mind": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "high",
            },
            "specialCircumstances": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
    );

    let replay_after_restart = post_command(&restarted, true, &set_mind_body);
    let replay_after_restart_decoded = assert_role_override_set_response(
        &replay_after_restart,
        &mind_id,
        ModelRole::Mind,
        &mind_override,
        &restarted.token,
    );
    assert_eq!(replay_after_restart_decoded, set_mind_decoded);
    let replay_drone_after_restart = post_command(&restarted, true, &set_drone_body);
    let replay_drone_decoded = assert_role_override_set_response(
        &replay_drone_after_restart,
        &drone_id,
        ModelRole::Drone,
        &drone_override,
        &restarted.token,
    );
    assert_eq!(replay_drone_decoded, set_drone_decoded);
    assert_role_snapshot(
        &restarted,
        4,
        &record_id,
        drone_only_overrides,
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash-preview",
                "thinkingLevel": "xhigh",
            }
        }),
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash-preview",
                "thinkingLevel": "xhigh",
            },
            "mind": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "high",
            },
            "specialCircumstances": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
    );
    let (_, page) = events_page(&restarted);
    assert_eq!(page.events.len(), 4);

    // 7. Clearing the last override yields an empty sparse overrides map.
    let clear_drone_body = command_body(
        &clear_drone_id,
        HubCommand::ClearRoleOverride(ClearRoleOverride {
            role: "drone".to_string(),
        }),
    );
    let clear_drone_response = post_command(&restarted, true, &clear_drone_body);
    assert_role_override_cleared_response(
        &clear_drone_response,
        &clear_drone_id,
        ModelRole::Drone,
        &restarted.token,
    );
    assert_role_snapshot(
        &restarted,
        5,
        &record_id,
        ModelRoleOverrides::default(),
        json!({}),
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "high",
            },
            "mind": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "high",
            },
            "specialCircumstances": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
    );

    // 8. Clearing an unset role succeeds as a no-op: the receipt is stored and
    // replay returns its result, but no settings or event are written.
    let clear_special_body = command_body(
        &clear_special_id,
        HubCommand::ClearRoleOverride(ClearRoleOverride {
            role: "special_circumstances".to_string(),
        }),
    );
    let clear_special_response = post_command(&restarted, true, &clear_special_body);
    let clear_special_decoded = assert_role_override_cleared_response(
        &clear_special_response,
        &clear_special_id,
        ModelRole::SpecialCircumstances,
        &restarted.token,
    );
    assert_eq!(
        clear_special_decoded.result,
        CommandResult::RoleOverrideCleared(RoleOverrideCleared {
            role: ModelRole::SpecialCircumstances,
        })
    );
    let default_roles = json!({
        "drone": {
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash",
            "thinkingLevel": "high",
        },
        "mind": {
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash",
            "thinkingLevel": "high",
        },
        "specialCircumstances": {
            "provider": "zai",
            "modelId": "glm-5.3-flashx",
            "thinkingLevel": "high",
        }
    });
    assert_role_snapshot(
        &restarted,
        5,
        &record_id,
        ModelRoleOverrides::default(),
        json!({}),
        default_roles.clone(),
    );
    let (_, page) = events_page(&restarted);
    assert_eq!(page.events.len(), 5);

    let replay_clear_special = post_command(&restarted, true, &clear_special_body);
    let replay_clear_special_decoded = assert_role_override_cleared_response(
        &replay_clear_special,
        &clear_special_id,
        ModelRole::SpecialCircumstances,
        &restarted.token,
    );
    assert_eq!(replay_clear_special_decoded, clear_special_decoded);
    let conflict_clear_special_body = command_body(
        &clear_special_id,
        HubCommand::ClearRoleOverride(ClearRoleOverride {
            role: "mind".to_string(),
        }),
    );
    let conflict_clear_special = post_command(&restarted, true, &conflict_clear_special_body);
    assert_conflict_error(&conflict_clear_special, &restarted.token);
    assert_role_snapshot(
        &restarted,
        5,
        &record_id,
        ModelRoleOverrides::default(),
        json!({}),
        default_roles,
    );

    let (raw_events, page) = events_page(&restarted);
    assert_eq!(page.events.len(), 5);
    let raw_events = raw_events["events"].as_array().expect("events array");
    assert_role_changed_event(raw_events, &page, 3, 4, json!({"role": "mind"}));
    assert_role_changed_event(raw_events, &page, 4, 5, json!({"role": "drone"}));

    let output = shutdown_process(restarted_guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "expected clean exit 0 on final SIGTERM, stderr: {}",
        output.stderr_str()
    );
}

#[test]
fn role_override_validation_refuses_invalid_commands_without_writes() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let initial = assert_snapshot(&info, "Tessik", None, 1, None);
    let record_id = initial.record_id.clone();

    let oversized_model_id = "m".repeat(129);
    let make = |n: u64, command: HubCommand| {
        let id = role_test_command_id(n);
        (id.clone(), command_body(&id, command))
    };
    let set = |role: &str, provider: &str, model_id: Option<&str>, thinking: Option<&str>| {
        HubCommand::SetRoleOverride(SetRoleOverride {
            role: role.to_string(),
            provider: provider.to_string(),
            model_id: model_id.map(str::to_string),
            thinking_level: thinking.map(str::to_string),
        })
    };
    let mut cases: Vec<(String, String, &'static str)> = Vec::new();
    let mut add = |n: u64, command: HubCommand, message: &'static str| {
        let (id, body) = make(n, command);
        cases.push((id, body, message));
    };
    add(
        0x201,
        set("bogus", "deepseek", None, None),
        "unknown model role",
    );
    add(
        0x202,
        set("mind", "bogus", None, None),
        "unknown model provider",
    );
    add(
        0x203,
        set("mind", "deepseek", None, Some("bogus")),
        "invalid thinking level",
    );
    add(
        0x204,
        set("mind", "local_jev", None, None),
        "chat model roles require provider deepseek or zai",
    );
    add(
        0x205,
        set("special_circumstances", "local_jev", None, None),
        "chat model roles require provider deepseek or zai",
    );
    add(
        0x206,
        set("mind", "deepseek", Some(""), None),
        "modelId must not be empty",
    );
    add(
        0x207,
        set("mind", "deepseek", Some(&oversized_model_id), None),
        "modelId must be at most 128 bytes",
    );
    add(
        0x208,
        set("mind", "deepseek", Some("bad model"), None),
        "modelId must be a string without whitespace or control characters",
    );
    add(
        0x209,
        set("sub_mind", "local_jev", None, None),
        "sub_mind overrides are not supported in V1",
    );
    add(
        0x20a,
        HubCommand::ClearRoleOverride(ClearRoleOverride {
            role: "sub_mind".to_string(),
        }),
        "sub_mind overrides are not supported in V1",
    );
    add(
        0x20b,
        HubCommand::ClearRoleOverride(ClearRoleOverride {
            role: "bogus".to_string(),
        }),
        "unknown model role",
    );

    for (command_id, body, message) in &cases {
        let response = post_command(&info, true, body);
        assert_error(
            &response,
            400,
            ErrorCode::InvalidCommand,
            message,
            &info.token,
        );
        assert_role_snapshot(
            &info,
            1,
            &record_id,
            ModelRoleOverrides::default(),
            json!({}),
            json!({
                "drone": {
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-flash",
                    "thinkingLevel": "high",
                },
                "mind": {
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-flash",
                    "thinkingLevel": "high",
                },
                "specialCircumstances": {
                    "provider": "zai",
                    "modelId": "glm-5.3-flashx",
                    "thinkingLevel": "high",
                }
            }),
        );
        let message = format!("invalid command {command_id} wrote state");
        let (_, page) = events_page(&info);
        // Invalid commands write nothing beyond the boot seed event.
        assert_eq!(page.events.len(), 1, "{message}");
        assert_eq!(page.events[0].event_type, EVENT_PROJECT_CREATED);
    }

    // Validation failures wrote no receipt: the first failed command id is
    // still reusable with a valid payload.
    let (first_id, _, _) = &cases[0];
    let valid_body = command_body(
        first_id,
        HubCommand::SetRoleOverride(SetRoleOverride {
            role: "mind".to_string(),
            provider: "zai".to_string(),
            model_id: None,
            thinking_level: None,
        }),
    );
    let response = post_command(&info, true, &valid_body);
    assert_role_override_set_response(
        &response,
        first_id,
        ModelRole::Mind,
        &RoleAssignment {
            provider: Provider::Zai,
            model_id: "glm-5.3-flashx".to_string(),
            thinking_level: Some(ThinkingLevel::High),
        },
        &info.token,
    );
    assert_role_snapshot(
        &info,
        2,
        &record_id,
        ModelRoleOverrides {
            mind: Some(RoleAssignment {
                provider: Provider::Zai,
                model_id: "glm-5.3-flashx".to_string(),
                thinking_level: Some(ThinkingLevel::High),
            }),
            ..Default::default()
        },
        json!({
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
        json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "high",
            },
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            },
            "specialCircumstances": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            }
        }),
    );

    let output = shutdown_process(guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "expected clean exit 0 on SIGTERM, stderr: {}",
        output.stderr_str()
    );
}
