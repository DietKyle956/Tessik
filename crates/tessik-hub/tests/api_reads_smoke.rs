//! Real-binary integration tests for authenticated snapshot and event reads.
//!
//! Every test spawns the compiled `tessik-hub` binary against an isolated
//! temporary `TESSIK_HOME` and talks to it over raw loopback TCP.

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
    ActorKind, AutonomyLevel, Card, CardAction, CardActionAuthoring, CardAuthor, CardAuthoring,
    CardCheck, CardCheckAuthoring, CardCreatedPayload, CardEffect, CardEffectRetryTurn,
    CardEvidence, CardEvidenceAuthoring, CardEvidenceSnapshot, CardPicture, CardPictureAuthoring,
    CardPictures, CardPicturesAuthoring, CardRevision, CardSnapshot, CardStatus, CheckStatus,
    EVENT_CARD_CREATED, EVENT_PROJECT_CREATED, ErrorCode, ErrorEnvelope, Event, EventActor,
    EventPayload, EventRefs, EventsResponse, ModelRoleAssignments, ModelRoleOverrides,
    PROTOCOL_VERSION, PROTOCOL_VERSION_HEADER, ProjectKind, Provider, ProviderStatus,
    ProviderVerification, RoleAssignment, Sequence, Settings, Snapshot, ThinkingLevel,
};
use tessik_core::{
    CardAuthorScope, CardIds, DEFAULT_EVENTS_LIMIT, MAX_EVENTS_LIMIT, MAX_HTTP_BODY_BYTES,
};
use tessik_store::{NewEvent, Store};

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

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

    fn seed_store(&self) -> Store {
        fs::create_dir_all(&self.home).expect("create temp home");
        Store::open(&self.home.join("hub.db")).expect("open store for seeding")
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
    #[cfg_attr(not(unix), allow(dead_code))]
    status: ExitStatus,
    #[cfg_attr(not(unix), allow(dead_code))]
    stderr: Vec<u8>,
}

impl ProcessOutput {
    #[cfg_attr(not(unix), allow(dead_code))]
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

fn base_headers(info: &HubInfo) -> HeaderList {
    vec![host_header(info), auth_header(info)]
}

fn header(name: &str, value: &str) -> Header {
    (name.to_string(), value.to_string())
}

fn fetch_snapshot(info: &HubInfo) -> Snapshot {
    let response = http_request(info.port, "GET", "/api/snapshot", &base_headers(info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/snapshot, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    serde_json::from_slice(&response.body).expect("Snapshot contract decode")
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

fn fetch_events(info: &HubInfo, query: &str) -> Vec<Event> {
    let path = if query.is_empty() {
        "/api/events".to_string()
    } else {
        format!("/api/events?{query}")
    };
    let response = http_request(info.port, "GET", &path, &base_headers(info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from {path}, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    let parsed: EventsResponse =
        serde_json::from_slice(&response.body).expect("EventsResponse contract decode");
    parsed.events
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
    assert_eq!(
        value["error"].as_object().map(|object| object.len()),
        Some(4),
        "unexpected error envelope: {}",
        response.body_text()
    );
    let envelope: ErrorEnvelope =
        serde_json::from_slice(&response.body).expect("ErrorEnvelope contract decode");
    assert_eq!(envelope.error.code, code);
    assert_eq!(envelope.error.message, message);
    assert_eq!(envelope.error.request_id.as_deref(), Some(request_id));
    assert!(!envelope.error.retryable);
    response.assert_safe_headers();
    response.assert_no_secret(token);
}

fn payload(fields: &[(&str, Value)]) -> EventPayload {
    let map = fields
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect::<BTreeMap<_, _>>();
    EventPayload::from_fields(map)
}

fn refs(
    project: Option<&str>,
    task: Option<&str>,
    drone: Option<&str>,
    card: Option<&str>,
    session: Option<&str>,
) -> EventRefs {
    EventRefs {
        project_id: project.map(str::to_string),
        task_id: task.map(str::to_string),
        drone_id: drone.map(str::to_string),
        card_id: card.map(str::to_string),
        session_id: session.map(str::to_string),
        ..EventRefs::default()
    }
}

fn seed_event(
    store: &Store,
    created_at_ms: i64,
    created_at: &str,
    event_type: &str,
    actor_kind: ActorKind,
    event_refs: EventRefs,
    fields: &[(&str, Value)],
) -> Event {
    let new_event = NewEvent {
        event_type: event_type.to_string(),
        actor: EventActor { kind: actor_kind },
        created_at_ms,
        refs: event_refs.clone(),
        payload: payload(fields),
    };
    let seq = store.append_event(new_event).expect("append seeded event");
    Event {
        seq: Sequence::try_from(seq).expect("event sequence fits U53"),
        event_type: event_type.to_string(),
        actor: EventActor { kind: actor_kind },
        created_at: created_at.to_string(),
        refs: event_refs,
        payload: payload(fields),
    }
}

const HOST_CARD_BODY: &str = "HOST-DECISION-BODY <p>choose wisely</p>";
const MIND_CARD_BODY: &str = "MIND-NOTE-BODY <p>plain note</p>";
const MEDIA_SCRIPT_BODY: &str = "<p>Choose wisely</p>\n<img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=\">\n<script>\r\nconst label = \"ready\";\r\nconsole.log(label);\r\n</script>";
const MEDIA_SCRIPT_SHA256: &str =
    "5a6c568ce5886f1f2e224134018a72614e6d41802b3c27918de837cebe710c9f";
const HOST_CREATED_MS: i64 = 1_797_439_820_617;
const HOST_CREATED_AT: &str = "2026-12-16T16:50:20.617Z";
const MIND_CREATED_MS: i64 = 1_797_439_821_617;
const MIND_CREATED_AT: &str = "2026-12-16T16:50:21.617Z";
const EVIDENCE_CARD_BODY: &str = "EVIDENCE-CARD-BODY <p>evidence detail</p>";
const PLAIN_CARD_BODY: &str = "PLAIN-CARD-BODY <p>no evidence</p>";
const EVIDENCE_WHAT_CHANGED: &str = "EVIDENCE-WHAT-CHANGED: introduced typed evidence";
const EVIDENCE_VERIFIED: &str = "EVIDENCE-VERIFIED: cargo test -p tessik-hub";
const EVIDENCE_RISK: &str = "EVIDENCE-RISK: additive encoding";
const EVIDENCE_NOT_DONE: &str = "EVIDENCE-NOT-DONE: desktop rendering";
const EVIDENCE_PICTURE_BYTES: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB";
const EVIDENCE_CREATED_MS: i64 = 1_797_439_840_617;
const EVIDENCE_CREATED_AT: &str = "2026-12-16T16:50:40.617Z";

struct SeededCards {
    host_card_id: String,
    host_revision_id: String,
    mind_card_id: String,
    mind_revision_id: String,
    host_card: Card,
    mind_card: Card,
    host_snapshot: CardSnapshot,
    mind_snapshot: CardSnapshot,
    host_revision: CardRevision,
    mind_revision: CardRevision,
    host_event: Event,
    mind_event: Event,
    record_id: String,
}

fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

fn card_ids(card: u128, revision: u128) -> CardIds {
    CardIds {
        card_id: entity(card),
        revision_id: entity(revision),
    }
}

fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};

    let digest = Sha256::digest(text.as_bytes());
    let mut encoded = String::with_capacity(digest.len() * 2);
    for byte in digest {
        encoded.push_str(&format!("{byte:02x}"));
    }
    encoded
}

fn retry_turn_effect() -> CardEffect {
    CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: entity(900),
    })
}

fn decision_action_authoring(
    id: &str,
    label: &str,
    default: Option<bool>,
    danger: Option<bool>,
    declines: Option<bool>,
    effect: Option<CardEffect>,
) -> CardActionAuthoring {
    CardActionAuthoring {
        id: id.to_string(),
        label: label.to_string(),
        default,
        danger,
        declines,
        effect,
    }
}

fn evidence_picture_authoring(
    artifact_id: &str,
    caption: &str,
    alt: &str,
    is_new: Option<bool>,
) -> CardPictureAuthoring {
    CardPictureAuthoring {
        artifact_id: artifact_id.to_string(),
        caption: caption.to_string(),
        alt: alt.to_string(),
        is_new,
    }
}

fn evidence_authoring() -> CardEvidenceAuthoring {
    CardEvidenceAuthoring {
        what_changed: EVIDENCE_WHAT_CHANGED.to_string(),
        verified: EVIDENCE_VERIFIED.to_string(),
        risk: EVIDENCE_RISK.to_string(),
        not_done: EVIDENCE_NOT_DONE.to_string(),
        pictures: CardPicturesAuthoring {
            before: vec![
                evidence_picture_authoring(&entity(701), "Before one", "Before one alt", None),
                evidence_picture_authoring(&entity(702), "Before two", "Before two alt", None),
            ],
            after: vec![
                evidence_picture_authoring(&entity(703), "After one", "After one alt", Some(true)),
                evidence_picture_authoring(&entity(704), "After two", "After two alt", None),
            ],
        },
        checks: vec![
            CardCheckAuthoring {
                name: "cargo test -p tessik-hub".to_string(),
                status: CheckStatus::Passed,
                summary: Some("hub tests passed".to_string()),
                log_artifact_id: Some(entity(705)),
            },
            CardCheckAuthoring {
                name: "swift test".to_string(),
                status: CheckStatus::Skipped,
                summary: None,
                log_artifact_id: None,
            },
        ],
    }
}

fn expected_evidence() -> CardEvidence {
    CardEvidence {
        what_changed: EVIDENCE_WHAT_CHANGED.to_string(),
        verified: EVIDENCE_VERIFIED.to_string(),
        risk: EVIDENCE_RISK.to_string(),
        not_done: EVIDENCE_NOT_DONE.to_string(),
        pictures: CardPictures {
            before: vec![
                CardPicture {
                    artifact_id: entity(701),
                    caption: "Before one".to_string(),
                    alt: "Before one alt".to_string(),
                    is_new: None,
                },
                CardPicture {
                    artifact_id: entity(702),
                    caption: "Before two".to_string(),
                    alt: "Before two alt".to_string(),
                    is_new: None,
                },
            ],
            after: vec![
                CardPicture {
                    artifact_id: entity(703),
                    caption: "After one".to_string(),
                    alt: "After one alt".to_string(),
                    is_new: Some(true),
                },
                CardPicture {
                    artifact_id: entity(704),
                    caption: "After two".to_string(),
                    alt: "After two alt".to_string(),
                    is_new: None,
                },
            ],
        },
        checks: vec![
            CardCheck {
                name: "cargo test -p tessik-hub".to_string(),
                status: CheckStatus::Passed,
                summary: Some("hub tests passed".to_string()),
                log_artifact_id: Some(entity(705)),
            },
            CardCheck {
                name: "swift test".to_string(),
                status: CheckStatus::Skipped,
                summary: None,
                log_artifact_id: None,
            },
        ],
    }
}

struct SeededEvidence {
    card_id: String,
    revision_id: String,
    plain_card_id: String,
}

fn seed_evidence_cards(sandbox: &Sandbox) -> SeededEvidence {
    let store = sandbox.seed_store();
    let card_id = entity(401);
    let revision_id = entity(402);
    let plain_card_id = entity(403);
    let plain_revision_id = entity(404);
    let evidence_authoring = CardAuthoring {
        project_id: Some(entity(501)),
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "Evidence card".to_string(),
        body: EVIDENCE_CARD_BODY.to_string(),
        actions: Vec::new(),
        evidence: Some(evidence_authoring()),
    };
    store
        .emit_card(
            &CardAuthorScope::Host,
            &evidence_authoring,
            CardIds {
                card_id: card_id.clone(),
                revision_id: revision_id.clone(),
            },
            EVIDENCE_CREATED_MS,
        )
        .expect("emit evidence card");
    let plain_authoring = CardAuthoring {
        project_id: Some(entity(501)),
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "Plain card".to_string(),
        body: PLAIN_CARD_BODY.to_string(),
        actions: Vec::new(),
        evidence: None,
    };
    store
        .emit_card(
            &CardAuthorScope::Host,
            &plain_authoring,
            CardIds {
                card_id: plain_card_id.clone(),
                revision_id: plain_revision_id,
            },
            EVIDENCE_CREATED_MS + 1_000,
        )
        .expect("emit plain card");
    store.close_clean().expect("close seeded store");
    SeededEvidence {
        card_id,
        revision_id,
        plain_card_id,
    }
}

fn seed_cards(sandbox: &Sandbox) -> SeededCards {
    let store = sandbox.seed_store();

    let host_authoring = CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: None,
        session_id: Some(entity(103)),
        title: "Ship it".to_string(),
        body: HOST_CARD_BODY.to_string(),
        actions: vec![
            decision_action_authoring(
                "approve",
                "Approve",
                Some(true),
                Some(false),
                Some(false),
                Some(retry_turn_effect()),
            ),
            decision_action_authoring(
                "decline",
                "Decline",
                Some(false),
                Some(true),
                Some(true),
                None,
            ),
        ],
        evidence: None,
    };
    let mind_authoring = CardAuthoring {
        project_id: Some(entity(201)),
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "Mind note".to_string(),
        body: MIND_CARD_BODY.to_string(),
        actions: Vec::new(),
        evidence: None,
    };

    store
        .emit_card(
            &CardAuthorScope::Host,
            &host_authoring,
            card_ids(1, 2),
            HOST_CREATED_MS,
        )
        .expect("emit host card");
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &mind_authoring,
            card_ids(3, 4),
            MIND_CREATED_MS,
        )
        .expect("emit mind card");
    let record_id = store.snapshot().expect("snapshot seeded store").record_id;
    store.close_clean().expect("close seeded store");

    let host_actions = vec![
        CardAction {
            id: "approve".to_string(),
            label: "Approve".to_string(),
            default: Some(true),
            danger: Some(false),
            declines: Some(false),
            effect: Some(retry_turn_effect()),
        },
        CardAction {
            id: "decline".to_string(),
            label: "Decline".to_string(),
            default: Some(false),
            danger: Some(true),
            declines: Some(true),
            effect: None,
        },
    ];
    let host_card_id = entity(1);
    let host_revision_id = entity(2);
    let mind_card_id = entity(3);
    let mind_revision_id = entity(4);
    let host_card = Card {
        id: host_card_id.clone(),
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: None,
        session_id: Some(entity(103)),
        author: CardAuthor::Host,
        title: "Ship it".to_string(),
        status: CardStatus::Open,
        current_revision_id: host_revision_id.clone(),
        actions: host_actions.clone(),
        evidence: None,
        read_at: None,
        answered_at: None,
        withdrawn_at: None,
        created_at: HOST_CREATED_AT.to_string(),
        updated_at: HOST_CREATED_AT.to_string(),
    };
    let mind_card = Card {
        id: mind_card_id.clone(),
        project_id: Some(entity(201)),
        task_id: None,
        drone_id: None,
        session_id: None,
        author: CardAuthor::Mind,
        title: "Mind note".to_string(),
        status: CardStatus::Open,
        current_revision_id: mind_revision_id.clone(),
        actions: Vec::new(),
        evidence: None,
        read_at: None,
        answered_at: None,
        withdrawn_at: None,
        created_at: MIND_CREATED_AT.to_string(),
        updated_at: MIND_CREATED_AT.to_string(),
    };
    let host_snapshot = CardSnapshot {
        id: host_card.id.clone(),
        project_id: host_card.project_id.clone(),
        task_id: host_card.task_id.clone(),
        drone_id: host_card.drone_id.clone(),
        session_id: host_card.session_id.clone(),
        author: host_card.author,
        title: host_card.title.clone(),
        status: host_card.status,
        current_revision_id: host_card.current_revision_id.clone(),
        actions: host_card.actions.clone(),
        evidence: None,
        read_at: host_card.read_at.clone(),
        answered_at: host_card.answered_at.clone(),
        withdrawn_at: host_card.withdrawn_at.clone(),
        created_at: host_card.created_at.clone(),
        updated_at: host_card.updated_at.clone(),
    };
    let mind_snapshot = CardSnapshot {
        id: mind_card.id.clone(),
        project_id: mind_card.project_id.clone(),
        task_id: mind_card.task_id.clone(),
        drone_id: mind_card.drone_id.clone(),
        session_id: mind_card.session_id.clone(),
        author: mind_card.author,
        title: mind_card.title.clone(),
        status: mind_card.status,
        current_revision_id: mind_card.current_revision_id.clone(),
        actions: mind_card.actions.clone(),
        evidence: None,
        read_at: mind_card.read_at.clone(),
        answered_at: mind_card.answered_at.clone(),
        withdrawn_at: mind_card.withdrawn_at.clone(),
        created_at: mind_card.created_at.clone(),
        updated_at: mind_card.updated_at.clone(),
    };
    let host_revision = CardRevision {
        revision_id: host_revision_id.clone(),
        card_id: host_card_id.clone(),
        body: HOST_CARD_BODY.to_string(),
        sha256: sha256_hex(HOST_CARD_BODY),
        revision_number: Sequence::try_from(1u64).expect("one fits U53"),
        created_at: HOST_CREATED_AT.to_string(),
    };
    let mind_revision = CardRevision {
        revision_id: mind_revision_id.clone(),
        card_id: mind_card_id.clone(),
        body: MIND_CARD_BODY.to_string(),
        sha256: sha256_hex(MIND_CARD_BODY),
        revision_number: Sequence::try_from(1u64).expect("one fits U53"),
        created_at: MIND_CREATED_AT.to_string(),
    };
    let host_project = entity(101);
    let host_task = entity(102);
    let host_session = entity(103);
    let mind_project = entity(201);
    let host_event = Event {
        seq: Sequence::try_from(1u64).expect("one fits U53"),
        event_type: EVENT_CARD_CREATED.to_string(),
        actor: EventActor {
            kind: ActorKind::Host,
        },
        created_at: HOST_CREATED_AT.to_string(),
        refs: refs(
            Some(&host_project),
            Some(&host_task),
            None,
            Some(&host_card_id),
            Some(&host_session),
        ),
        payload: EventPayload::from_card_created(&CardCreatedPayload {
            card_id: host_card_id.clone(),
            revision_id: host_revision_id.clone(),
            title: "Ship it".to_string(),
            status: CardStatus::Open,
        }),
    };
    let mind_event = Event {
        seq: Sequence::try_from(2u64).expect("two fits U53"),
        event_type: EVENT_CARD_CREATED.to_string(),
        actor: EventActor {
            kind: ActorKind::Mind,
        },
        created_at: MIND_CREATED_AT.to_string(),
        refs: refs(Some(&mind_project), None, None, Some(&mind_card_id), None),
        payload: EventPayload::from_card_created(&CardCreatedPayload {
            card_id: mind_card_id.clone(),
            revision_id: mind_revision_id.clone(),
            title: "Mind note".to_string(),
            status: CardStatus::Open,
        }),
    };

    SeededCards {
        host_card_id,
        host_revision_id,
        mind_card_id,
        mind_revision_id,
        host_card,
        mind_card,
        host_snapshot,
        mind_snapshot,
        host_revision,
        mind_revision,
        host_event,
        mind_event,
        record_id,
    }
}

#[test]
fn fresh_snapshot_matches_contract_shape() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let response = http_request(info.port, "GET", "/api/snapshot", &base_headers(&info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/snapshot, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);

    let snapshot: Snapshot = serde_json::from_slice(&response.body).expect("Snapshot decode");
    assert_eq!(snapshot.protocol_version, PROTOCOL_VERSION);
    assert_eq!(snapshot.protocol_version, "1.0.0");
    assert_eq!(snapshot.hub_name, "Tessik");
    assert_eq!(
        snapshot.seq,
        Sequence::try_from(1u64).expect("one fits U53"),
        "fresh Hub boots with exactly the personal-project seed event"
    );
    assert_eq!(
        snapshot.record_id.len(),
        36,
        "recordId must be a UUID string"
    );
    assert!(
        snapshot
            .record_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-'),
        "recordId must be hex and hyphens: {}",
        snapshot.record_id
    );
    assert_eq!(
        snapshot
            .record_id
            .bytes()
            .filter(|byte| *byte == b'-')
            .count(),
        4
    );
    // The startup seed projects exactly one locked Personal Project with no
    // repository or Curved binding (ADR 0012).
    assert_eq!(snapshot.projects.len(), 1);
    let personal = &snapshot.projects[0];
    assert_eq!(personal.key, "PERSONAL");
    assert_eq!(personal.name, "Personal");
    assert_eq!(personal.kind, ProjectKind::Personal);
    assert_eq!(personal.autonomy, AutonomyLevel::LocalMerge);
    assert_eq!(personal.default_repo_id, None);
    assert_eq!(personal.curved_base_url, None);
    assert_eq!(personal.curved_project_key, None);
    assert!(!personal.id.is_empty());
    assert!(snapshot.tasks.is_empty());
    assert!(snapshot.drones.is_empty());
    assert!(snapshot.sessions.is_empty());
    assert!(snapshot.cards.is_empty());
    assert!(snapshot.devices.is_empty());
    assert!(snapshot.standing_directions.is_empty());
    assert_eq!(snapshot.settings, default_settings(None));

    let value = response.json();
    let object = value.as_object().expect("snapshot is a JSON object");
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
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
        ]
    );
    assert_eq!(value["seq"], json!(1));
    assert_eq!(value["projects"].as_array().map(Vec::len), Some(1));
    assert_eq!(value["settings"], default_settings_json(None));

    let meta = http_request(info.port, "GET", "/api/meta", &[host_header(&info)], &[]);
    assert_eq!(meta.status, 200);
    meta.assert_safe_headers();

    drop(guard);
}

#[test]
fn seeded_events_support_pagination_filters_and_restart_preservation() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;

    let store = sandbox.seed_store();
    let e1 = seed_event(
        &store,
        1_797_439_820_617,
        "2026-12-16T16:50:20.617Z",
        "project_created",
        ActorKind::Host,
        refs(Some("p1"), None, None, None, None),
        &[("name", json!("Alpha")), ("count", json!(1))],
    );
    let e2 = seed_event(
        &store,
        1_797_439_821_000,
        "2026-12-16T16:50:21.000Z",
        "task_created",
        ActorKind::Mind,
        refs(Some("p1"), Some("t1"), None, None, None),
        &[("title", json!("Task one")), ("flag", json!(true))],
    );
    let e3 = seed_event(
        &store,
        1_797_439_822_050,
        "2026-12-16T16:50:22.050Z",
        "drone_started",
        ActorKind::Drone,
        refs(Some("p1"), Some("t1"), Some("d1"), None, None),
        &[("attempt", json!(2))],
    );
    let e4 = seed_event(
        &store,
        1_797_439_823_999,
        "2026-12-16T16:50:23.999Z",
        "card_created",
        ActorKind::Mind,
        refs(Some("p2"), Some("t2"), None, Some("c1"), None),
        &[("cardId", json!("c1")), ("nested", json!({"x": [1, 2]}))],
    );
    let e5 = seed_event(
        &store,
        1_797_439_820_617,
        "2026-12-16T16:50:20.617Z",
        "session_started",
        ActorKind::Host,
        refs(None, Some("t2"), None, None, Some("s1")),
        &[],
    );
    let expected = vec![e1, e2, e3, e4, e5];
    let record_id = store.snapshot().expect("snapshot seeded store").record_id;
    store.close_clean().expect("close seeded store");

    let (guard, info) = spawn_hub(sandbox.command(), home);
    let snapshot = fetch_snapshot(&info);
    assert_eq!(snapshot.record_id, record_id);
    assert_eq!(
        snapshot.seq,
        Sequence::try_from(6u64).expect("six fits U53"),
        "five seeded events plus the personal-project seed event"
    );
    // The startup seed projects exactly one Personal Project; its id anchors
    // the seed-event assertions below.
    assert_eq!(snapshot.projects.len(), 1);
    let personal_id = snapshot.projects[0].id.clone();

    let all_events = fetch_events(&info, "");
    assert_eq!(all_events.len(), 6);
    assert_eq!(all_events[..5], expected);
    let seed_event = &all_events[5];
    assert_eq!(seed_event.event_type, EVENT_PROJECT_CREATED);
    assert_eq!(
        seed_event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(
        seed_event.refs.project_id.as_deref(),
        Some(personal_id.as_str())
    );

    assert_eq!(fetch_events(&info, ""), all_events);
    assert_eq!(fetch_events(&info, "afterSeq=2"), all_events[2..].to_vec());
    assert_eq!(fetch_events(&info, "beforeSeq=4"), expected[..3].to_vec());
    assert_eq!(
        fetch_events(&info, "afterSeq=2&beforeSeq=5"),
        expected[2..4].to_vec()
    );
    assert_eq!(fetch_events(&info, "limit=2"), expected[..2].to_vec());
    assert_eq!(
        fetch_events(&info, "afterSeq=1&limit=2"),
        expected[1..3].to_vec()
    );
    assert_eq!(fetch_events(&info, "projectId=p1"), expected[..3].to_vec());
    assert_eq!(fetch_events(&info, "projectId=p2"), expected[3..4].to_vec());
    assert_eq!(
        fetch_events(&info, "projectId=p%31"),
        expected[..3].to_vec()
    );
    assert_eq!(fetch_events(&info, "projectId="), Vec::<Event>::new());
    assert_eq!(
        fetch_events(&info, "projectId=missing"),
        Vec::<Event>::new()
    );
    assert_eq!(fetch_events(&info, "taskId=t1"), expected[1..3].to_vec());
    assert_eq!(fetch_events(&info, "taskId=t2"), expected[3..5].to_vec());
    assert_eq!(fetch_events(&info, "droneId=d1"), expected[2..3].to_vec());
    assert_eq!(fetch_events(&info, "cardId=c1"), expected[3..4].to_vec());
    assert_eq!(fetch_events(&info, "sessionId=s1"), expected[4..5].to_vec());
    assert_eq!(fetch_events(&info, "sessionId="), Vec::<Event>::new());
    assert_eq!(
        fetch_events(&info, "projectId=p1&taskId=t1&droneId=d1"),
        expected[2..3].to_vec()
    );
    assert_eq!(
        fetch_events(&info, "projectId=p1&cardId=c1"),
        Vec::<Event>::new()
    );
    assert_eq!(
        fetch_events(&info, &format!("limit={MAX_EVENTS_LIMIT}")),
        all_events
    );
    assert_eq!(
        fetch_events(&info, &format!("afterSeq={}", u64::from(Sequence::MAX))),
        Vec::<Event>::new()
    );

    let output = shutdown_process(guard);
    #[cfg(unix)]
    {
        assert_eq!(
            output.status.code(),
            Some(0),
            "clean SIGTERM shutdown must exit 0\nstderr: {}",
            output.stderr_str()
        );
        assert!(!home.join("hub.json").exists());
    }

    let (guard, restarted) = spawn_hub(sandbox.command(), home);
    assert_ne!(restarted.token, info.token, "token must rotate on restart");
    let restarted_snapshot = fetch_snapshot(&restarted);
    assert_eq!(restarted_snapshot.record_id, record_id);
    assert_eq!(
        restarted_snapshot.seq,
        Sequence::try_from(6u64).expect("six fits U53"),
        "restart must not duplicate the personal-project seed"
    );
    assert_eq!(fetch_events(&restarted, ""), all_events);
    assert_eq!(
        fetch_events(&restarted, "afterSeq=4"),
        all_events[4..].to_vec()
    );
    assert_eq!(
        fetch_events(&restarted, &format!("projectId={personal_id}")),
        vec![seed_event.clone()]
    );

    drop(output);
    let _ = shutdown_process(guard);
    let check_store = Store::open(&home.join("hub.db")).expect("reopen store after clean stop");
    assert!(check_store.prior_clean_shutdown());
    check_store.close_clean().expect("close reopened store");
}

#[test]
fn auth_rejects_missing_wrong_malformed_duplicate_and_wrong_host() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let host = host_header(&info);
    let bearer = auth_header(&info);

    let cases: Vec<(&str, &str, HeaderList)> = vec![
        ("GET", "/api/snapshot", vec![host.clone()]),
        (
            "GET",
            "/api/snapshot",
            vec![host.clone(), header("Authorization", "Bearer wrong-token")],
        ),
        (
            "GET",
            "/api/snapshot",
            vec![host.clone(), header("Authorization", "Token valid-token")],
        ),
        (
            "GET",
            "/api/snapshot",
            vec![host.clone(), header("Authorization", "Bearer")],
        ),
        (
            "GET",
            "/api/snapshot",
            vec![host.clone(), header("Authorization", "Bearer ")],
        ),
        (
            "GET",
            "/api/snapshot",
            vec![
                host.clone(),
                header("Authorization", &format!("Bearer{}", info.token)),
            ],
        ),
        (
            "GET",
            "/api/snapshot",
            vec![host.clone(), bearer.clone(), bearer.clone()],
        ),
        (
            "GET",
            "/api/snapshot",
            vec![
                host.clone(),
                bearer.clone(),
                header("Authorization", "Bearer wrong"),
            ],
        ),
        ("GET", "/api/events", vec![host.clone()]),
        ("GET", "/api/auth/session", vec![host.clone()]),
    ];
    for (method, path, headers) in &cases {
        let response = http_request(info.port, method, path, headers, &[]);
        assert_error(
            &response,
            401,
            ErrorCode::Unauthorized,
            "unauthorized",
            &info.token,
        );
    }

    let malformed_scheme = vec![
        host.clone(),
        header("Authorization", &format!("bearer {}", info.token)),
    ];
    let response = http_request(info.port, "GET", "/api/snapshot", &malformed_scheme, &[]);
    assert_error(
        &response,
        401,
        ErrorCode::Unauthorized,
        "unauthorized",
        &info.token,
    );

    let trailing = vec![
        host.clone(),
        header("Authorization", &format!("Bearer {} extra", info.token)),
    ];
    let response = http_request(info.port, "GET", "/api/snapshot", &trailing, &[]);
    assert_error(
        &response,
        401,
        ErrorCode::Unauthorized,
        "unauthorized",
        &info.token,
    );

    let wrong_host = format!("127.0.0.1:{}", info.port.wrapping_add(1));
    let response = http_request(
        info.port,
        "GET",
        "/api/snapshot",
        &[header("Host", &wrong_host), bearer.clone()],
        &[],
    );
    assert_error(
        &response,
        403,
        ErrorCode::Forbidden,
        "invalid host",
        &info.token,
    );

    let localhost_host = format!("localhost:{}", info.port);
    let response = http_request(
        info.port,
        "GET",
        "/api/snapshot",
        &[header("Host", &localhost_host), bearer.clone()],
        &[],
    );
    assert_error(
        &response,
        403,
        ErrorCode::Forbidden,
        "invalid host",
        &info.token,
    );

    let response = http_request(
        info.port,
        "GET",
        "/api/unknown",
        &[header("Host", &wrong_host), bearer.clone()],
        &[],
    );
    assert_error(
        &response,
        403,
        ErrorCode::Forbidden,
        "invalid host",
        &info.token,
    );

    let query_token_path = format!("/api/snapshot?token={}", info.token);
    let response = http_request(info.port, "GET", &query_token_path, &[host], &[]);
    assert_error(
        &response,
        401,
        ErrorCode::Unauthorized,
        "unauthorized",
        &info.token,
    );

    let meta = http_request(info.port, "GET", "/api/meta", &[host_header(&info)], &[]);
    assert_eq!(meta.status, 200);
    meta.assert_safe_headers();

    drop(guard);
}

#[test]
fn origin_allowlist_accepts_exact_allowed_and_rejects_arbitrary_or_multiple() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    fs::create_dir_all(&sandbox.home).expect("create home");
    fs::write(
        sandbox.home.join("config.toml"),
        "hub_name = \"Origin Hub\"\ndev_origin = \"http://localhost:3000\"\n",
    )
    .expect("write config.toml");
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let originless = http_request(info.port, "GET", "/api/snapshot", &base_headers(&info), &[]);
    assert_eq!(originless.status, 200);
    originless.assert_safe_headers();

    for allowed in [
        "tauri://localhost",
        "http://tauri.localhost",
        "http://localhost:3000",
    ] {
        let mut headers = base_headers(&info);
        headers.push(header("Origin", allowed));
        let response = http_request(info.port, "GET", "/api/snapshot", &headers, &[]);
        assert_eq!(
            response.status,
            200,
            "origin {allowed} must pass, body: {}",
            response.body_text()
        );
        response.assert_safe_headers();
        response.assert_no_secret(&info.token);
    }

    for rejected in [
        "http://evil.example",
        "http://localhost:3000/",
        "http://localhost:3001",
        "https://localhost:3000",
        "tauri://localhost:1234",
        "null",
    ] {
        let mut headers = base_headers(&info);
        headers.push(header("Origin", rejected));
        let response = http_request(info.port, "GET", "/api/snapshot", &headers, &[]);
        assert_error(
            &response,
            403,
            ErrorCode::Forbidden,
            "invalid origin",
            &info.token,
        );
    }

    let mut multiple = base_headers(&info);
    multiple.push(header("Origin", "tauri://localhost"));
    multiple.push(header("Origin", "http://tauri.localhost"));
    let response = http_request(info.port, "GET", "/api/snapshot", &multiple, &[]);
    assert_error(
        &response,
        403,
        ErrorCode::Forbidden,
        "invalid origin",
        &info.token,
    );

    let mut duplicate_same = base_headers(&info);
    duplicate_same.push(header("Origin", "tauri://localhost"));
    duplicate_same.push(header("Origin", "tauri://localhost"));
    let response = http_request(info.port, "GET", "/api/snapshot", &duplicate_same, &[]);
    assert_error(
        &response,
        403,
        ErrorCode::Forbidden,
        "invalid origin",
        &info.token,
    );

    let mut allowed_no_bearer = vec![host_header(&info)];
    allowed_no_bearer.push(header("Origin", "tauri://localhost"));
    let response = http_request(info.port, "GET", "/api/snapshot", &allowed_no_bearer, &[]);
    assert_error(
        &response,
        401,
        ErrorCode::Unauthorized,
        "unauthorized",
        &info.token,
    );

    let mut denied_no_bearer = vec![host_header(&info)];
    denied_no_bearer.push(header("Origin", "http://evil.example"));
    let response = http_request(info.port, "GET", "/api/snapshot", &denied_no_bearer, &[]);
    assert_error(
        &response,
        403,
        ErrorCode::Forbidden,
        "invalid origin",
        &info.token,
    );

    let mut meta_allowed = vec![host_header(&info)];
    meta_allowed.push(header("Origin", "tauri://localhost"));
    let response = http_request(info.port, "GET", "/api/meta", &meta_allowed, &[]);
    assert_eq!(response.status, 200);
    response.assert_safe_headers();

    let mut meta_denied = vec![host_header(&info)];
    meta_denied.push(header("Origin", "http://evil.example"));
    let response = http_request(info.port, "GET", "/api/meta", &meta_denied, &[]);
    assert_error(
        &response,
        403,
        ErrorCode::Forbidden,
        "invalid origin",
        &info.token,
    );

    drop(guard);
}

#[test]
fn body_cap_and_content_type_rules_apply_to_mutations_only() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let host = host_header(&info);
    let bearer = auth_header(&info);

    let mut over_cap_headers = base_headers(&info);
    over_cap_headers.push(header("Content-Type", "application/json"));
    let over_cap_body = vec![b'a'; MAX_HTTP_BODY_BYTES + 1];
    let response = http_request(
        info.port,
        "POST",
        "/api/snapshot",
        &over_cap_headers,
        &over_cap_body,
    );
    assert_error(
        &response,
        400,
        ErrorCode::InvalidCommand,
        "request body too large",
        &info.token,
    );

    let mut at_cap_headers = base_headers(&info);
    at_cap_headers.push(header("Content-Type", "application/json"));
    let at_cap_body = vec![b' '; MAX_HTTP_BODY_BYTES];
    let response = http_request(
        info.port,
        "POST",
        "/api/snapshot",
        &at_cap_headers,
        &at_cap_body,
    );
    assert_error(
        &response,
        400,
        ErrorCode::InvalidCommand,
        "method not allowed",
        &info.token,
    );

    let missing_content_type = http_request(
        info.port,
        "POST",
        "/api/snapshot",
        &base_headers(&info),
        b"{}",
    );
    assert_error(
        &missing_content_type,
        400,
        ErrorCode::InvalidCommand,
        "content-type must be application/json",
        &info.token,
    );

    let mut text_plain_headers = base_headers(&info);
    text_plain_headers.push(header("Content-Type", "text/plain"));
    let text_plain = http_request(
        info.port,
        "POST",
        "/api/snapshot",
        &text_plain_headers,
        b"{}",
    );
    assert_error(
        &text_plain,
        400,
        ErrorCode::InvalidCommand,
        "content-type must be application/json",
        &info.token,
    );

    let mut duplicate_content_type = base_headers(&info);
    duplicate_content_type.push(header("Content-Type", "application/json"));
    duplicate_content_type.push(header("Content-Type", "text/plain"));
    let duplicate = http_request(
        info.port,
        "POST",
        "/api/snapshot",
        &duplicate_content_type,
        b"{}",
    );
    assert_error(
        &duplicate,
        400,
        ErrorCode::InvalidCommand,
        "content-type must be application/json",
        &info.token,
    );

    let mut json_headers = base_headers(&info);
    json_headers.push(header("Content-Type", "application/json"));
    let wrong_method = http_request(info.port, "POST", "/api/snapshot", &json_headers, b"{}");
    assert_error(
        &wrong_method,
        400,
        ErrorCode::InvalidCommand,
        "method not allowed",
        &info.token,
    );

    for content_type in ["Application/JSON", "application/json; charset=utf-8"] {
        let mut headers = base_headers(&info);
        headers.push(header("Content-Type", content_type));
        let response = http_request(info.port, "POST", "/api/snapshot", &headers, b"{}");
        assert_error(
            &response,
            400,
            ErrorCode::InvalidCommand,
            "method not allowed",
            &info.token,
        );
    }

    for method in ["PUT", "PATCH", "DELETE"] {
        let response = http_request(
            info.port,
            method,
            "/api/snapshot",
            &base_headers(&info),
            b"{}",
        );
        assert_error(
            &response,
            400,
            ErrorCode::InvalidCommand,
            "content-type must be application/json",
            &info.token,
        );
    }

    let mut meta_headers = vec![host];
    let meta_post = http_request(info.port, "POST", "/api/meta", &meta_headers, &[]);
    assert_error(
        &meta_post,
        400,
        ErrorCode::InvalidCommand,
        "method not allowed",
        &info.token,
    );
    meta_headers.push(header("Content-Type", "text/plain"));
    let meta_post_text = http_request(info.port, "POST", "/api/meta", &meta_headers, &[]);
    assert_error(
        &meta_post_text,
        400,
        ErrorCode::InvalidCommand,
        "method not allowed",
        &info.token,
    );

    let mut get_headers = vec![host_header(&info), bearer];
    get_headers.push(header("Content-Type", "text/plain"));
    let get_ok = http_request(info.port, "GET", "/api/snapshot", &get_headers, &[]);
    assert_eq!(get_ok.status, 200);
    get_ok.assert_safe_headers();

    drop(guard);
}

#[test]
fn unknown_routes_and_bad_queries_return_uniform_envelopes() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let home_text = sandbox.home.display().to_string();

    for path in ["/api/nope", "/api/snapshot/extra", "/api/auth/session"] {
        let response = http_request(info.port, "GET", path, &base_headers(&info), &[]);
        assert_error(
            &response,
            404,
            ErrorCode::NotFound,
            "not found",
            &info.token,
        );
        assert!(!response.body_text().contains(&home_text));
    }

    let mut json_headers = base_headers(&info);
    json_headers.push(header("Content-Type", "application/json"));
    let post_auth_session = http_request(
        info.port,
        "POST",
        "/api/auth/session",
        &json_headers,
        b"{\"token\":\"x\"}",
    );
    assert_error(
        &post_auth_session,
        404,
        ErrorCode::NotFound,
        "not found",
        &info.token,
    );
    let post_unknown = http_request(info.port, "POST", "/api/nope", &json_headers, b"{}");
    assert_error(
        &post_unknown,
        404,
        ErrorCode::NotFound,
        "not found",
        &info.token,
    );

    let post_snapshot = http_request(info.port, "POST", "/api/snapshot", &json_headers, b"{}");
    assert_error(
        &post_snapshot,
        400,
        ErrorCode::InvalidCommand,
        "method not allowed",
        &info.token,
    );
    for method in ["PUT", "PATCH", "DELETE"] {
        let response = http_request(info.port, method, "/api/events", &json_headers, b"{}");
        assert_error(
            &response,
            400,
            ErrorCode::InvalidCommand,
            "method not allowed",
            &info.token,
        );
    }

    let over_limit = format!("limit={}", MAX_EVENTS_LIMIT + 1);
    let after_over_max = format!("afterSeq={}", u64::from(Sequence::MAX) + 1);
    let before_over_max = format!("beforeSeq={}", u64::from(Sequence::MAX) + 1);
    let bad_queries = [
        ("foo=1", "invalid query"),
        ("after_seq=1", "invalid query"),
        ("limit=2&limit=3", "invalid query"),
        ("afterSeq=abc", "invalid query"),
        ("afterSeq=-1", "invalid query"),
        (after_over_max.as_str(), "invalid query"),
        (before_over_max.as_str(), "invalid query"),
        ("afterSeq=1&afterSeq=2", "invalid query"),
        ("projectId=p1&projectId=p2", "invalid query"),
        ("limit=0", "invalid limit"),
        (over_limit.as_str(), "invalid limit"),
        ("limit=abc", "invalid limit"),
        ("limit=-1", "invalid limit"),
        ("limit=", "invalid limit"),
        ("projectId", "invalid query"),
        ("projectId=%zz", "invalid query"),
        ("projectId=%", "invalid query"),
    ];
    for (query, message) in bad_queries {
        let path = format!("/api/events?{query}");
        let response = http_request(info.port, "GET", &path, &base_headers(&info), &[]);
        assert_error(
            &response,
            400,
            ErrorCode::InvalidCommand,
            message,
            &info.token,
        );
        let body = response.body_text();
        assert!(!body.contains(&home_text), "error leaked home path: {body}");
        assert!(!body.contains("hub.db"), "error leaked db name: {body}");
    }

    // A fresh Hub carries exactly the personal-project seed event; this test
    // issues no other commands, so nothing else may appear.
    let seeded = fetch_events(&info, &format!("limit={MAX_EVENTS_LIMIT}"));
    assert_eq!(seeded.len(), 1);
    assert_eq!(seeded[0].event_type, EVENT_PROJECT_CREATED);
    assert_eq!(u64::from(seeded[0].seq), 1);
    assert_eq!(
        fetch_events(&info, &format!("afterSeq={}", u64::from(Sequence::MAX))),
        Vec::<Event>::new()
    );
    assert_eq!(fetch_events(&info, "beforeSeq=0"), Vec::<Event>::new());
    assert_eq!(fetch_events(&info, "projectId="), Vec::<Event>::new());

    drop(guard);
}

#[test]
fn settings_map_string_and_bad_setting_type_returns_internal() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;

    let store = sandbox.seed_store();
    store
        .set_setting("hub_name", "\"Store Hub\"", 1_797_439_820_617)
        .expect("seed hub_name setting");
    store
        .set_setting("future_key", "{\"enabled\":true}", 1_797_439_820_617)
        .expect("seed unknown setting");
    let record_id = store.snapshot().expect("snapshot seeded store").record_id;
    store.close_clean().expect("close seeded store");

    let (guard, info) = spawn_hub(sandbox.command(), home);
    let snapshot = fetch_snapshot(&info);
    assert_eq!(snapshot.hub_name, "Store Hub");
    assert_eq!(snapshot.record_id, record_id);
    assert_eq!(snapshot.settings, default_settings(Some("Store Hub")));
    let response = http_request(info.port, "GET", "/api/snapshot", &base_headers(&info), &[]);
    assert_eq!(response.status, 200);
    assert_eq!(
        response.json()["settings"],
        default_settings_json(Some("Store Hub"))
    );
    let meta = http_request(info.port, "GET", "/api/meta", &[host_header(&info)], &[]);
    assert_eq!(meta.status, 200);
    assert_eq!(meta.json()["hubName"], json!("Store Hub"));

    let output = shutdown_process(guard);
    #[cfg(unix)]
    assert_eq!(
        output.status.code(),
        Some(0),
        "clean SIGTERM shutdown must exit 0\nstderr: {}",
        output.stderr_str()
    );
    #[cfg(not(unix))]
    let _ = output;

    // Non-hex canary: cannot collide with the hex requestId in the envelope.
    let bad_setting_value = "42091.73";
    let store = Store::open(&home.join("hub.db")).expect("reopen store");
    store
        .set_setting("hub_name", bad_setting_value, 1_797_439_820_618)
        .expect("seed bad hub_name setting");
    store.close_clean().expect("close store");

    let (guard, bad_info) = spawn_hub(sandbox.command(), home);
    let response = http_request(
        bad_info.port,
        "GET",
        "/api/snapshot",
        &base_headers(&bad_info),
        &[],
    );
    assert_error(
        &response,
        500,
        ErrorCode::Internal,
        "internal error",
        &bad_info.token,
    );
    let body = response.body_text();
    assert!(
        !body.contains(bad_setting_value),
        "internal error leaked setting value: {body}"
    );
    assert!(
        !body.contains(&home.display().to_string()),
        "internal error leaked home path: {body}"
    );
    assert!(
        !body.contains("hub.db"),
        "internal error leaked db name: {body}"
    );
    assert!(!body.contains("SQL"), "internal error leaked SQL: {body}");
    assert!(
        !body.contains("setting"),
        "internal error leaked internal detail: {body}"
    );

    let meta = http_request(
        bad_info.port,
        "GET",
        "/api/meta",
        &[host_header(&bad_info)],
        &[],
    );
    assert_error(
        &meta,
        500,
        ErrorCode::Internal,
        "internal error",
        &bad_info.token,
    );
    let meta_body = meta.body_text();
    assert!(
        !meta_body.contains(bad_setting_value),
        "internal error leaked setting value: {meta_body}"
    );
    assert!(
        !meta_body.contains(&home.display().to_string()),
        "internal error leaked home path: {meta_body}"
    );
    assert!(
        !meta_body.contains("hub.db"),
        "internal error leaked db name: {meta_body}"
    );
    assert!(
        !meta_body.contains("SQL"),
        "internal error leaked SQL: {meta_body}"
    );
    assert!(
        !meta_body.contains("setting"),
        "internal error leaked internal detail: {meta_body}"
    );

    drop(guard);
}

#[test]
fn settings_projection_resolves_overrides_and_sanitizes_provider_status() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let store = sandbox.seed_store();
    store
        .set_setting(
            "model_roles",
            r#"{"special_circumstances":{"provider":"deepseek","modelId":"deepseek-v4-flash","thinkingLevel":"low"}}"#,
            1_797_439_820_617,
        )
        .expect("seed model_roles override");
    store
        .set_setting(
            "provider_status",
            r#"{
                "deepseek":{"verification":"verified","checkedAt":1797439820617,"apiKey":"SECRET-KEY"},
                "zai":{"verification":"rejected","checkedAt":"2026-12-16T16:50:20.617Z"},
                "local_jev":{"verification":"verified","checkedAt":1}
            }"#,
            1_797_439_820_617,
        )
        .expect("seed provider_status");
    store.close_clean().expect("close seeded store");

    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let response = http_request(info.port, "GET", "/api/snapshot", &base_headers(&info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/snapshot, body: {}",
        response.body_text()
    );
    let body = response.body_text();
    let snapshot: Snapshot = serde_json::from_slice(&response.body).expect("Snapshot decode");

    let snapshot_roles = snapshot
        .settings
        .model_roles
        .as_ref()
        .expect("snapshot settings always include resolved model roles");
    let default_roles = default_settings(None)
        .model_roles
        .expect("default settings include resolved model roles");
    assert_eq!(snapshot_roles.mind, default_roles.mind);
    assert_eq!(snapshot_roles.drone, default_roles.drone);
    let special = &snapshot_roles.special_circumstances;
    assert_eq!(special.provider, Provider::Deepseek);
    assert_eq!(special.model_id, "deepseek-v4-flash");
    assert_eq!(special.thinking_level, Some(ThinkingLevel::Low));
    assert!(snapshot.settings.model_role_overrides.mind.is_none());
    assert!(snapshot.settings.model_role_overrides.drone.is_none());
    assert_eq!(
        snapshot.settings.model_role_overrides.special_circumstances,
        Some(RoleAssignment {
            provider: Provider::Deepseek,
            model_id: "deepseek-v4-flash".to_string(),
            thinking_level: Some(ThinkingLevel::Low),
        })
    );

    // The real binary test sandbox forces the keychain seam unavailable, so
    // both providers project as unconfigured and unverified.
    assert_eq!(
        snapshot.settings.provider_status,
        vec![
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
        ]
    );
    let raw_settings = response.json()["settings"].clone();
    assert_eq!(
        raw_settings["providerStatus"],
        json!([
            {"configured": false, "provider": "deepseek", "verification": "unverified"},
            {"configured": false, "provider": "zai", "verification": "unverified"}
        ])
    );
    let raw_settings_text = raw_settings.to_string();
    for forbidden in ["checkedAt", "local_jev", "sub_mind", "apiKey", "SECRET-KEY"] {
        assert!(
            !raw_settings_text.contains(forbidden),
            "snapshot settings leaked {forbidden}: {raw_settings_text}"
        );
    }
    assert!(
        !body.contains("SECRET-KEY") && !body.contains("checkedAt"),
        "snapshot body leaked internal provider status detail"
    );

    drop(guard);
}

#[test]
fn malformed_model_roles_and_provider_status_fail_without_leaking_values() {
    let _serial = serial();
    let cases = [
        (
            "model_roles",
            r#"{"mind":{"provider":"deepseek","modelId":"SENTINEL_77c1","thinkingLevel":"bogus"}}"#,
        ),
        ("model_roles", r#""SENTINEL_77c2""#),
        (
            "provider_status",
            r#"{"deepseek":{"verification":"SENTINEL_77c3","checkedAt":1}}"#,
        ),
        ("provider_status", r#"{"zai":"SENTINEL_77c4"}"#),
        ("provider_status", r#""SENTINEL_77c5""#),
    ];

    for (key, value) in cases {
        let sandbox = Sandbox::new();
        let store = sandbox.seed_store();
        store
            .set_setting(key, value, 1_797_439_820_617)
            .expect("seed malformed setting");
        store.close_clean().expect("close seeded store");

        let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
        let headers = vec![host_header(&info), auth_header(&info)];
        let snapshot = http_request(info.port, "GET", "/api/snapshot", &headers, &[]);
        assert_error(
            &snapshot,
            500,
            ErrorCode::Internal,
            "internal error",
            &info.token,
        );
        let snapshot_body = snapshot.body_text();
        assert!(
            !snapshot_body.contains("SENTINEL_77c"),
            "/api/snapshot leaked malformed setting value: {snapshot_body}"
        );
        for forbidden in ["setting", "SQL", "hub.db", "checkedAt"] {
            assert!(
                !snapshot_body.contains(forbidden),
                "/api/snapshot leaked internal detail {forbidden:?}: {snapshot_body}"
            );
        }

        // Meta only needs the stored hub name, so malformed role or provider
        // settings must not break the unauthenticated pre-auth probe.
        let meta = http_request(info.port, "GET", "/api/meta", &[host_header(&info)], &[]);
        assert_eq!(meta.status, 200, "meta body: {}", meta.body_text());
        meta.assert_safe_headers();
        assert_eq!(meta.json()["hubName"], json!("Tessik"));
        let meta_body = meta.body_text();
        assert!(
            !meta_body.contains("SENTINEL_77c"),
            "/api/meta leaked malformed setting value: {meta_body}"
        );
        for forbidden in ["setting", "SQL", "hub.db", "checkedAt"] {
            assert!(
                !meta_body.contains(forbidden),
                "/api/meta leaked internal detail {forbidden:?}: {meta_body}"
            );
        }
        let output = shutdown_process(guard);
        #[cfg(unix)]
        assert_eq!(
            output.status.code(),
            Some(0),
            "clean SIGTERM shutdown must exit 0\nstderr: {}",
            output.stderr_str()
        );
        #[cfg(not(unix))]
        let _ = output;
    }
}

#[test]
fn core_limit_constants_match_documented_values() {
    assert_eq!(MAX_HTTP_BODY_BYTES, 1_048_576);
    assert_eq!(DEFAULT_EVENTS_LIMIT, 100);
    assert_eq!(MAX_EVENTS_LIMIT, 500);
}

#[test]
fn card_snapshot_events_and_restart_populate_cards_without_bodies() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let seeded = seed_cards(&sandbox);
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let response = http_request(info.port, "GET", "/api/snapshot", &base_headers(&info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/snapshot, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    let snapshot: Snapshot = serde_json::from_slice(&response.body).expect("Snapshot decode");
    assert_eq!(snapshot.record_id, seeded.record_id);
    assert_eq!(
        snapshot.seq,
        Sequence::try_from(3u64).expect("three fits U53"),
        "two seeded card events plus the personal-project seed event"
    );
    assert_eq!(
        snapshot.cards,
        vec![seeded.host_snapshot.clone(), seeded.mind_snapshot.clone()]
    );

    let value = response.json();
    let cards = value["cards"].as_array().expect("snapshot cards array");
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0]["id"], json!(seeded.host_card_id));
    assert_eq!(cards[0]["projectId"], json!(entity(101)));
    assert_eq!(cards[0]["taskId"], json!(entity(102)));
    assert_eq!(cards[0]["droneId"], Value::Null);
    assert_eq!(cards[0]["sessionId"], json!(entity(103)));
    assert_eq!(cards[0]["author"], json!("host"));
    assert_eq!(cards[0]["title"], json!("Ship it"));
    assert_eq!(cards[0]["status"], json!("open"));
    assert_eq!(
        cards[0]["currentRevisionId"],
        json!(seeded.host_revision_id)
    );
    assert_eq!(
        cards[0]["actions"],
        serde_json::to_value(&seeded.host_snapshot.actions).expect("serialize actions")
    );
    assert_eq!(cards[0]["readAt"], Value::Null);
    assert_eq!(cards[0]["answeredAt"], Value::Null);
    assert_eq!(cards[0]["withdrawnAt"], Value::Null);
    assert_eq!(cards[0]["createdAt"], json!(HOST_CREATED_AT));
    assert_eq!(cards[0]["updatedAt"], json!(HOST_CREATED_AT));
    assert_eq!(cards[1]["author"], json!("mind"));
    assert_eq!(cards[1]["taskId"], Value::Null);
    assert_eq!(cards[1]["droneId"], Value::Null);
    assert_eq!(cards[1]["sessionId"], Value::Null);
    assert_eq!(cards[1]["actions"], json!([]));

    let raw = response.body_text();
    for forbidden in [
        HOST_CARD_BODY,
        MIND_CARD_BODY,
        "\"body\"",
        "\"html\"",
        "\"evidence\"",
    ] {
        assert!(
            !raw.contains(forbidden),
            "snapshot leaked forbidden content {forbidden:?}: {raw}"
        );
    }

    let events = fetch_events(&info, "");
    // The startup seed contributes the final event: the host personal-project
    // creation carrying only non-secret facts (ADR 0012).
    assert_eq!(events.len(), 3);
    assert_eq!(
        events[..2],
        vec![seeded.host_event.clone(), seeded.mind_event.clone()]
    );
    let personal_event = &events[2];
    assert_eq!(u64::from(personal_event.seq), u64::from(snapshot.seq));
    assert_eq!(personal_event.event_type, EVENT_PROJECT_CREATED);
    assert_eq!(
        personal_event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    let personal_id = snapshot
        .projects
        .first()
        .expect("seeded personal project")
        .id
        .clone();
    assert_eq!(
        personal_event.refs.project_id.as_deref(),
        Some(personal_id.as_str())
    );
    let mut seed_keys: Vec<&str> = personal_event
        .payload
        .fields
        .keys()
        .map(String::as_str)
        .collect();
    seed_keys.sort_unstable();
    assert_eq!(seed_keys, vec!["autonomy", "key", "kind", "name"]);
    assert_eq!(personal_event.payload.fields["key"], json!("PERSONAL"));
    assert_eq!(personal_event.payload.fields["name"], json!("Personal"));
    assert_eq!(personal_event.payload.fields["kind"], json!("personal"));
    assert_eq!(
        personal_event.payload.fields["autonomy"],
        json!("local_merge")
    );
    for event in &events[..2] {
        assert_eq!(event.event_type, EVENT_CARD_CREATED);
        let keys: Vec<&str> = event.payload.fields.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["cardId", "revisionId", "status", "title"]);
        let payload_json = serde_json::to_string(&event.payload).expect("serialize payload");
        assert!(!payload_json.contains(HOST_CARD_BODY));
        assert!(!payload_json.contains(MIND_CARD_BODY));
        assert!(!event.payload.fields.contains_key("body"));
        assert!(!event.payload.fields.contains_key("actions"));
        assert!(!event.payload.fields.contains_key("evidence"));
    }
    assert_eq!(
        fetch_events(&info, &format!("cardId={}", seeded.host_card_id)),
        vec![seeded.host_event.clone()]
    );

    let output = shutdown_process(guard);
    #[cfg(unix)]
    assert_eq!(
        output.status.code(),
        Some(0),
        "clean SIGTERM shutdown must exit 0\nstderr: {}",
        output.stderr_str()
    );
    #[cfg(not(unix))]
    let _ = output;

    let (guard, restarted) = spawn_hub(sandbox.command(), &sandbox.home);
    let restarted_snapshot = fetch_snapshot(&restarted);
    assert_eq!(restarted_snapshot.record_id, seeded.record_id);
    assert_eq!(restarted_snapshot.seq, snapshot.seq);
    assert_eq!(restarted_snapshot.cards, snapshot.cards);
    assert_eq!(fetch_events(&restarted, ""), events);
    let _ = shutdown_process(guard);
}

#[test]
fn card_detail_and_revision_reads_return_contract_shapes_and_uniform_404s() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let seeded = seed_cards(&sandbox);
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let detail_path = format!("/api/cards/{}", seeded.host_card_id);
    let response = http_request(info.port, "GET", &detail_path, &base_headers(&info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from {detail_path}, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    let card: Card = serde_json::from_slice(&response.body).expect("Card decode");
    assert_eq!(card, seeded.host_card);
    let value = response.json();
    assert!(value.get("body").is_none());
    assert!(value.get("evidence").is_none());
    assert!(value.get("html").is_none());
    for forbidden in [
        HOST_CARD_BODY,
        MIND_CARD_BODY,
        "\"body\"",
        "\"evidence\"",
        "\"html\"",
    ] {
        assert!(
            !response.body_text().contains(forbidden),
            "card detail leaked forbidden content {forbidden:?}: {}",
            response.body_text()
        );
    }

    let mind_path = format!("/api/cards/{}", seeded.mind_card_id);
    let mindset = http_request(info.port, "GET", &mind_path, &base_headers(&info), &[]);
    assert_eq!(
        mindset.status,
        200,
        "expected 200 from {mind_path}, body: {}",
        mindset.body_text()
    );
    mindset.assert_safe_headers();
    mindset.assert_no_secret(&info.token);
    let mind_card: Card = serde_json::from_slice(&mindset.body).expect("Card decode");
    assert_eq!(mind_card, seeded.mind_card);
    assert_eq!(mindset.json()["actions"], json!([]));

    let revision_path = format!(
        "/api/cards/{}/revisions/{}",
        seeded.host_card_id, seeded.host_revision_id
    );
    let response = http_request(info.port, "GET", &revision_path, &base_headers(&info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from {revision_path}, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    let revision: CardRevision =
        serde_json::from_slice(&response.body).expect("CardRevision decode");
    assert_eq!(revision, seeded.host_revision);
    let value = response.json();
    assert_eq!(value["body"], json!(HOST_CARD_BODY));
    assert_eq!(value["sha256"], json!(seeded.host_revision.sha256));
    assert_eq!(value["revisionNumber"], json!(1));
    assert_eq!(value["createdAt"], json!(HOST_CREATED_AT));
    assert_eq!(value["cardId"], json!(seeded.host_card_id));
    assert_eq!(value["revisionId"], json!(seeded.host_revision_id));

    let mind_revision_path = format!(
        "/api/cards/{}/revisions/{}",
        seeded.mind_card_id, seeded.mind_revision_id
    );
    let response = http_request(
        info.port,
        "GET",
        &mind_revision_path,
        &base_headers(&info),
        &[],
    );
    assert_eq!(response.status, 200, "body: {}", response.body_text());
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    let mind_revision: CardRevision =
        serde_json::from_slice(&response.body).expect("CardRevision decode");
    assert_eq!(mind_revision, seeded.mind_revision);
    assert_eq!(response.json()["body"], json!(MIND_CARD_BODY));

    let home_text = sandbox.home.display().to_string();
    let missing_card = format!("/api/cards/{}", entity(999));
    let missing_revision = format!(
        "/api/cards/{}/revisions/{}",
        seeded.host_card_id,
        entity(998)
    );
    let malformed_revision = format!("/api/cards/{}/revisions/not-a-uuid", seeded.host_card_id);
    let mismatched_revision = format!(
        "/api/cards/{}/revisions/{}",
        seeded.mind_card_id, seeded.host_revision_id
    );
    let missing_card_with_revision = format!(
        "/api/cards/{}/revisions/{}",
        entity(999),
        seeded.host_revision_id
    );
    let unknown_suffix = format!("/api/cards/{}/nope", seeded.host_card_id);
    for path in [
        &missing_card,
        &missing_revision,
        &malformed_revision,
        &mismatched_revision,
        &missing_card_with_revision,
        &unknown_suffix,
    ] {
        let response = http_request(info.port, "GET", path, &base_headers(&info), &[]);
        assert_error(
            &response,
            404,
            ErrorCode::NotFound,
            "not found",
            &info.token,
        );
        let body = response.body_text();
        assert!(!body.contains(&home_text), "error leaked home path: {body}");
        assert!(!body.contains("hub.db"), "error leaked db name: {body}");
        assert!(!body.contains("SQL"), "error leaked SQL: {body}");
    }

    drop(guard);
}

#[test]
fn card_detail_returns_full_evidence_with_ordered_pictures_and_checks() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let seeded = seed_evidence_cards(&sandbox);
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let artifact_before_one = entity(701);
    let artifact_log = entity(705);

    let path = format!("/api/cards/{}", seeded.card_id);
    let response = http_request(info.port, "GET", &path, &base_headers(&info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from {path}, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);

    let card: Card = serde_json::from_slice(&response.body).expect("Card decode");
    assert_eq!(card.author, CardAuthor::Host);
    assert_eq!(card.title, "Evidence card");
    assert_eq!(card.created_at, EVIDENCE_CREATED_AT);
    assert_eq!(card.updated_at, EVIDENCE_CREATED_AT);
    assert_eq!(card.evidence, Some(expected_evidence()));

    let value = response.json();
    assert!(value.get("body").is_none());
    assert!(value.get("html").is_none());
    let evidence = &value["evidence"];
    assert_eq!(evidence["whatChanged"], json!(EVIDENCE_WHAT_CHANGED));
    assert_eq!(evidence["verified"], json!(EVIDENCE_VERIFIED));
    assert_eq!(evidence["risk"], json!(EVIDENCE_RISK));
    assert_eq!(evidence["notDone"], json!(EVIDENCE_NOT_DONE));
    let pictures = &evidence["pictures"];
    let before = pictures["before"].as_array().expect("before array");
    assert_eq!(before.len(), 2);
    assert_eq!(before[0]["artifactId"], json!(entity(701)));
    assert_eq!(before[1]["artifactId"], json!(entity(702)));
    assert!(before.iter().all(|picture| picture.get("isNew").is_none()));
    let after = pictures["after"].as_array().expect("after array");
    assert_eq!(after.len(), 2);
    assert_eq!(after[0]["artifactId"], json!(entity(703)));
    assert_eq!(after[0]["isNew"], json!(true));
    assert_eq!(after[1]["artifactId"], json!(entity(704)));
    assert!(after[1].get("isNew").is_none());
    assert_eq!(
        evidence["checks"],
        json!([
            {
                "name": "cargo test -p tessik-hub",
                "status": "passed",
                "summary": "hub tests passed",
                "logArtifactId": entity(705),
            },
            {
                "name": "swift test",
                "status": "skipped",
            }
        ])
    );
    let detail_raw = response.body_text();
    assert!(
        !detail_raw.contains(EVIDENCE_PICTURE_BYTES),
        "detail must reference artifact ids, not bytes: {detail_raw}"
    );
    assert!(
        !detail_raw.contains(EVIDENCE_CARD_BODY),
        "detail must not carry the card body: {detail_raw}"
    );

    let revision_path = format!(
        "/api/cards/{}/revisions/{}",
        seeded.card_id, seeded.revision_id
    );
    let revision_response =
        http_request(info.port, "GET", &revision_path, &base_headers(&info), &[]);
    assert_eq!(
        revision_response.status,
        200,
        "expected 200 from {revision_path}, body: {}",
        revision_response.body_text()
    );
    revision_response.assert_safe_headers();
    revision_response.assert_no_secret(&info.token);
    let revision: CardRevision =
        serde_json::from_slice(&revision_response.body).expect("CardRevision decode");
    assert_eq!(revision.body, EVIDENCE_CARD_BODY);
    let revision_raw = revision_response.body_text();
    for forbidden in [
        EVIDENCE_WHAT_CHANGED,
        EVIDENCE_VERIFIED,
        EVIDENCE_RISK,
        EVIDENCE_NOT_DONE,
        "\"evidence\"",
        "\"whatChanged\"",
        "\"pictures\"",
        "\"checks\"",
        artifact_before_one.as_str(),
        artifact_log.as_str(),
    ] {
        assert!(
            !revision_raw.contains(forbidden),
            "revision leaked evidence content {forbidden:?}: {revision_raw}"
        );
    }

    let events = fetch_events(&info, &format!("cardId={}", seeded.card_id));
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event.event_type, EVENT_CARD_CREATED);
    let keys: Vec<&str> = event.payload.fields.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["cardId", "revisionId", "status", "title"]);
    let events_raw = serde_json::to_string(&events).expect("serialize events");
    for forbidden in [
        EVIDENCE_WHAT_CHANGED,
        EVIDENCE_VERIFIED,
        EVIDENCE_RISK,
        EVIDENCE_NOT_DONE,
        EVIDENCE_CARD_BODY,
        "\"evidence\"",
        "\"whatChanged\"",
        "\"pictures\"",
        "\"checks\"",
        artifact_before_one.as_str(),
        artifact_log.as_str(),
    ] {
        assert!(
            !events_raw.contains(forbidden),
            "events leaked evidence content {forbidden:?}: {events_raw}"
        );
    }
    assert!(!event.payload.fields.contains_key("evidence"));

    drop(guard);
}

#[test]
fn snapshot_projects_evidence_metadata_without_narrative_text() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let seeded = seed_evidence_cards(&sandbox);
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let artifact_before_one = entity(701);
    let artifact_log = entity(705);

    let response = http_request(info.port, "GET", "/api/snapshot", &base_headers(&info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/snapshot, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);

    let snapshot: Snapshot = serde_json::from_slice(&response.body).expect("Snapshot decode");
    assert_eq!(snapshot.cards.len(), 2);
    let expected = expected_evidence();
    assert_eq!(snapshot.cards[0].id, seeded.card_id);
    assert_eq!(
        snapshot.cards[0].evidence,
        Some(CardEvidenceSnapshot {
            pictures: expected.pictures,
            checks: expected.checks,
        })
    );
    assert_eq!(snapshot.cards[1].id, seeded.plain_card_id);
    assert_eq!(snapshot.cards[1].evidence, None);

    let value = response.json();
    let cards = value["cards"].as_array().expect("snapshot cards array");
    assert_eq!(cards.len(), 2);
    let evidence = &cards[0]["evidence"];
    let mut keys: Vec<&str> = evidence
        .as_object()
        .expect("evidence object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["checks", "pictures"]);
    for key in ["whatChanged", "verified", "risk", "notDone"] {
        assert!(
            evidence.get(key).is_none(),
            "snapshot evidence must omit narrative field {key}: {evidence}"
        );
    }
    assert_eq!(
        evidence["pictures"]["before"][0]["artifactId"],
        json!(entity(701))
    );
    assert_eq!(
        evidence["pictures"]["before"][1]["artifactId"],
        json!(entity(702))
    );
    assert!(evidence["pictures"]["before"][0].get("isNew").is_none());
    assert_eq!(
        evidence["pictures"]["after"][0]["artifactId"],
        json!(entity(703))
    );
    assert_eq!(evidence["pictures"]["after"][0]["isNew"], json!(true));
    assert_eq!(
        evidence["pictures"]["after"][1]["artifactId"],
        json!(entity(704))
    );
    assert!(evidence["pictures"]["after"][1].get("isNew").is_none());
    assert_eq!(evidence["checks"][0]["status"], json!("passed"));
    assert_eq!(evidence["checks"][0]["logArtifactId"], json!(entity(705)));
    assert_eq!(evidence["checks"][1]["name"], json!("swift test"));
    assert!(
        cards[1].get("evidence").is_none(),
        "cards without evidence must omit the evidence field: {}",
        cards[1]
    );

    let raw = response.body_text();
    assert!(raw.contains(artifact_before_one.as_str()));
    assert!(raw.contains(artifact_log.as_str()));
    for forbidden in [
        EVIDENCE_WHAT_CHANGED,
        EVIDENCE_VERIFIED,
        EVIDENCE_RISK,
        EVIDENCE_NOT_DONE,
        "\"whatChanged\"",
        "\"verified\"",
        "\"risk\"",
        "\"notDone\"",
        EVIDENCE_CARD_BODY,
        PLAIN_CARD_BODY,
        EVIDENCE_PICTURE_BYTES,
        "\"body\"",
        "\"html\"",
    ] {
        assert!(
            !raw.contains(forbidden),
            "snapshot leaked forbidden content {forbidden:?}: {raw}"
        );
    }

    drop(guard);
}

#[test]
fn evidence_checks_are_host_only_at_hub_authoring_boundary() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let store = sandbox.seed_store();
    let expected_refusal =
        "invalid store input: only host-authored cards may declare evidence checks";

    let mind_authoring = CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "Mind evidence".to_string(),
        body: "MIND-EVIDENCE-BODY".to_string(),
        actions: Vec::new(),
        evidence: Some(evidence_authoring()),
    };
    let mind_err = store
        .emit_card(
            &CardAuthorScope::Mind,
            &mind_authoring,
            CardIds {
                card_id: entity(601),
                revision_id: entity(602),
            },
            EVIDENCE_CREATED_MS,
        )
        .expect_err("mind-supplied checks must be refused");
    assert_eq!(mind_err.to_string(), expected_refusal);
    assert!(
        store
            .card_by_id(&entity(601))
            .expect("query refused mind card")
            .is_none(),
        "refused mind card must not be persisted"
    );

    let drone_task = entity(611);
    let drone_id = entity(612);
    let drone_authoring = CardAuthoring {
        project_id: Some(entity(610)),
        task_id: Some(drone_task.clone()),
        drone_id: Some(drone_id.clone()),
        session_id: None,
        title: "Drone evidence".to_string(),
        body: "DRONE-EVIDENCE-BODY".to_string(),
        actions: Vec::new(),
        evidence: Some(evidence_authoring()),
    };
    let drone_err = store
        .emit_card(
            &CardAuthorScope::Drone {
                task_id: drone_task,
                drone_id,
            },
            &drone_authoring,
            CardIds {
                card_id: entity(613),
                revision_id: entity(614),
            },
            EVIDENCE_CREATED_MS,
        )
        .expect_err("drone-supplied checks must be refused");
    assert_eq!(drone_err.to_string(), expected_refusal);
    assert!(
        store
            .card_by_id(&entity(613))
            .expect("query refused drone card")
            .is_none(),
        "refused drone card must not be persisted"
    );

    let host_authoring = CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "Host evidence".to_string(),
        body: "HOST-EVIDENCE-BODY".to_string(),
        actions: Vec::new(),
        evidence: Some(evidence_authoring()),
    };
    store
        .emit_card(
            &CardAuthorScope::Host,
            &host_authoring,
            CardIds {
                card_id: entity(621),
                revision_id: entity(622),
            },
            EVIDENCE_CREATED_MS,
        )
        .expect("host-supplied checks must be accepted");
    let stored = store
        .card_by_id(&entity(621))
        .expect("query host card")
        .expect("host card exists");
    assert_eq!(stored.evidence, Some(expected_evidence()));
    store.close_clean().expect("close seeded store");
}

#[test]
fn card_revision_preserves_media_and_crlf_script_body_verbatim() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let store = sandbox.seed_store();
    let card_ids = card_ids(301, 302);
    let created_at_ms = 1_797_439_830_617i64;
    let created_at = "2026-12-16T16:50:30.617Z";
    let authoring = CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "Scripted image".to_string(),
        body: MEDIA_SCRIPT_BODY.to_string(),
        actions: Vec::new(),
        evidence: None,
    };
    store
        .emit_card(
            &CardAuthorScope::Host,
            &authoring,
            card_ids.clone(),
            created_at_ms,
        )
        .expect("emit card with media and inline script");
    store.close_clean().expect("close seeded store");

    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let revision_path = format!(
        "/api/cards/{}/revisions/{}",
        card_ids.card_id, card_ids.revision_id
    );
    let response = http_request(info.port, "GET", &revision_path, &base_headers(&info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from {revision_path}, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);

    let revision: CardRevision =
        serde_json::from_slice(&response.body).expect("CardRevision decode");
    assert_eq!(
        revision.body.as_bytes(),
        MEDIA_SCRIPT_BODY.as_bytes(),
        "revision body must be byte-for-byte verbatim"
    );
    assert!(revision.body.contains("\r\n"), "CRLF must be preserved");
    assert_eq!(revision.sha256, MEDIA_SCRIPT_SHA256);
    assert_eq!(revision.sha256, sha256_hex(MEDIA_SCRIPT_BODY));
    assert_eq!(revision.revision_id, card_ids.revision_id);
    assert_eq!(revision.card_id, card_ids.card_id);
    assert_eq!(revision.created_at, created_at);

    let value = response.json();
    assert_eq!(value["body"], json!(MEDIA_SCRIPT_BODY));
    assert_eq!(value["sha256"], json!(MEDIA_SCRIPT_SHA256));
    assert_eq!(value["revisionNumber"], json!(1));
    assert_eq!(value["createdAt"], json!(created_at));
    assert_eq!(value["cardId"], json!(card_ids.card_id));
    assert_eq!(value["revisionId"], json!(card_ids.revision_id));

    drop(guard);
}

#[test]
fn card_read_routes_enforce_auth_host_method_content_type_and_protocol() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let seeded = seed_cards(&sandbox);
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let card_path = format!("/api/cards/{}", seeded.host_card_id);
    let revision_path = format!(
        "/api/cards/{}/revisions/{}",
        seeded.host_card_id, seeded.host_revision_id
    );
    let routes = [card_path.as_str(), revision_path.as_str()];
    let host = host_header(&info);
    let bearer = auth_header(&info);

    for path in routes {
        let unauthorized_cases: [HeaderList; 5] = [
            vec![host.clone()],
            vec![host.clone(), header("Authorization", "Bearer wrong-token")],
            vec![
                host.clone(),
                header("Authorization", &format!("Token {}", info.token)),
            ],
            vec![host.clone(), header("Authorization", "Bearer")],
            vec![host.clone(), bearer.clone(), bearer.clone()],
        ];
        for headers in &unauthorized_cases {
            let response = http_request(info.port, "GET", path, headers, &[]);
            assert_error(
                &response,
                401,
                ErrorCode::Unauthorized,
                "unauthorized",
                &info.token,
            );
        }
        let lowercase_scheme = vec![
            host.clone(),
            header("Authorization", &format!("bearer {}", info.token)),
        ];
        let response = http_request(info.port, "GET", path, &lowercase_scheme, &[]);
        assert_error(
            &response,
            401,
            ErrorCode::Unauthorized,
            "unauthorized",
            &info.token,
        );

        let wrong_host = format!("127.0.0.1:{}", info.port.wrapping_add(1));
        let response = http_request(
            info.port,
            "GET",
            path,
            &[header("Host", &wrong_host), bearer.clone()],
            &[],
        );
        assert_error(
            &response,
            403,
            ErrorCode::Forbidden,
            "invalid host",
            &info.token,
        );

        let headers = base_headers(&info);
        let response = http_request(info.port, "GET", path, &headers, &[]);
        assert_eq!(
            response.status,
            200,
            "expected 200 from {path}, body: {}",
            response.body_text()
        );
        response.assert_safe_headers();
        response.assert_no_secret(&info.token);

        let mut text_headers = base_headers(&info);
        text_headers.push(header("Content-Type", "text/plain"));
        let response = http_request(info.port, "GET", path, &text_headers, &[]);
        assert_eq!(
            response.status,
            200,
            "GET with text/plain content-type must succeed, body: {}",
            response.body_text()
        );
        response.assert_safe_headers();
        response.assert_no_secret(&info.token);

        let mut json_headers = base_headers(&info);
        json_headers.push(header("Content-Type", "application/json"));
        for method in ["POST", "PUT", "PATCH", "DELETE"] {
            let response = http_request(info.port, method, path, &json_headers, b"{}");
            assert_error(
                &response,
                400,
                ErrorCode::InvalidCommand,
                "method not allowed",
                &info.token,
            );
        }

        let mut version_headers = base_headers(&info);
        version_headers.push(header(PROTOCOL_VERSION_HEADER, "2.0.0"));
        let response = http_request(info.port, "GET", path, &version_headers, &[]);
        assert_error(
            &response,
            426,
            ErrorCode::ProtocolIncompatible,
            &format!("protocol version incompatible; Hub protocol version is {PROTOCOL_VERSION}"),
            &info.token,
        );
    }

    drop(guard);
}
