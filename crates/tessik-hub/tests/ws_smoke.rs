//! Real-binary TES-39 WebSocket smoke suite.
//!
//! Every test spawns the compiled `tessik-hub` binary against an isolated
//! temporary `TESSIK_HOME` and talks to it over a raw loopback RFC6455 client
//! built on `TcpStream`, so no extra dependency is required.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Barrier, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use tessik_contract::{
    ActorKind, CardAuthoring, CardCheckAuthoring, CardEvidenceAuthoring, CardPictureAuthoring,
    CardPicturesAuthoring, CheckStatus, EventActor, EventPayload, EventRefs, PROTOCOL_VERSION,
    WS_CLOSE_FORBIDDEN, WS_CLOSE_PROTOCOL_INCOMPATIBLE, WS_CLOSE_UNAUTHORIZED,
};
use tessik_core::{
    CardAuthorScope, CardIds, MAX_MISSED_PONGS, MAX_REPLAY_BATCH_BYTES, MAX_REPLAY_BATCH_EVENTS,
    MAX_STREAM_SUBSCRIPTIONS, MAX_WS_FRAME_BYTES,
};
use tessik_store::{NewEvent, Store};

mod common;

use common::{
    SENTINELS, Sentinels, assert_error_object, assert_log_files_sanitized, log_file_entries,
};

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const WS_TIMEOUT: Duration = Duration::from_secs(5);
const PING_INTERVAL_ENV: &str = "TESSIK_TEST_WS_PING_INTERVAL_MS";
const WS_CLOSE_NORMAL: u16 = 1000;
const WS_EVIDENCE_CARD_ID: &str = "0190d8f0-0000-7000-8000-000000000901";
const WS_EVIDENCE_REVISION_ID: &str = "0190d8f0-0000-7000-8000-000000000902";
const WS_EVIDENCE_BEFORE_ARTIFACT: &str = "0190d8f0-0000-7000-8000-000000000903";
const WS_EVIDENCE_LOG_ARTIFACT: &str = "0190d8f0-0000-7000-8000-000000000904";
const WS_THREAD_CARD_ID: &str = "0190d8f0-0000-7000-8000-000000000910";
const WS_THREAD_REVISION_ID: &str = "0190d8f0-0000-7000-8000-000000000911";
const WS_THREAD_CARD_BODY: &str = "WS-THREAD-CARD-BODY-SECRET";
const WS_EVIDENCE_BODY: &str = "WS-EVIDENCE-BODY <p>evidence</p>";
const WS_EVIDENCE_WHAT_CHANGED: &str = "WS-EVIDENCE-WHAT-CHANGED: ws replay";
const WS_EVIDENCE_VERIFIED: &str = "WS-EVIDENCE-VERIFIED: ws tests";
const WS_EVIDENCE_RISK: &str = "WS-EVIDENCE-RISK: none";
const WS_EVIDENCE_NOT_DONE: &str = "WS-EVIDENCE-NOT-DONE: nothing";
const WS_CLOSE_MESSAGE_TOO_BIG: u16 = 1009;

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
            PING_INTERVAL_ENV,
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

    fn seed_events(&self, count: usize) -> (String, u64) {
        self.seed_events_with_pads(count, |index| {
            if index == 0 {
                // One event is large enough to exercise an extended WebSocket
                // frame length.
                "y".repeat(70_000)
            } else {
                "x".repeat(4096)
            }
        })
    }

    fn seed_events_with_payload_bytes(&self, count: usize, payload_bytes: usize) -> (String, u64) {
        self.seed_events_with_pads(count, |_| "z".repeat(payload_bytes))
    }

    fn seed_events_with_pads<F>(&self, count: usize, pad_for: F) -> (String, u64)
    where
        F: Fn(usize) -> String,
    {
        fs::create_dir_all(&self.home).expect("create temp home");
        let store = Store::open(&self.home.join("hub.db")).expect("open store for seeding");
        let base_ms = 1_797_439_820_617_i64;
        for index in 0..count {
            let mut fields = BTreeMap::new();
            fields.insert("index".to_string(), json!(index));
            fields.insert("pad".to_string(), Value::String(pad_for(index)));
            let seq = store
                .append_event(NewEvent {
                    event_type: "seed_event".to_string(),
                    actor: EventActor {
                        kind: ActorKind::Host,
                    },
                    created_at_ms: base_ms + index as i64,
                    refs: EventRefs::default(),
                    payload: EventPayload::from_fields(fields),
                })
                .expect("append seeded event");
            assert_eq!(seq, (index + 1) as u64);
        }
        let snapshot = store.snapshot().expect("snapshot seeded store");
        store.close_clean().expect("close seeded store");
        (snapshot.record_id, snapshot.seq)
    }
}

fn seed_evidence_card(sandbox: &Sandbox) -> (String, u64) {
    fs::create_dir_all(&sandbox.home).expect("create temp home");
    let store = Store::open(&sandbox.home.join("hub.db")).expect("open store for seeding");
    let authoring = CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "WS evidence card".to_string(),
        body: WS_EVIDENCE_BODY.to_string(),
        actions: Vec::new(),
        evidence: Some(CardEvidenceAuthoring {
            what_changed: WS_EVIDENCE_WHAT_CHANGED.to_string(),
            verified: WS_EVIDENCE_VERIFIED.to_string(),
            risk: WS_EVIDENCE_RISK.to_string(),
            not_done: WS_EVIDENCE_NOT_DONE.to_string(),
            pictures: CardPicturesAuthoring {
                before: vec![CardPictureAuthoring {
                    artifact_id: WS_EVIDENCE_BEFORE_ARTIFACT.to_string(),
                    caption: "Before".to_string(),
                    alt: "Before alt".to_string(),
                    is_new: None,
                }],
                after: Vec::new(),
            },
            checks: vec![CardCheckAuthoring {
                name: "ws check".to_string(),
                status: CheckStatus::Passed,
                summary: Some("summary".to_string()),
                log_artifact_id: Some(WS_EVIDENCE_LOG_ARTIFACT.to_string()),
            }],
        }),
    };
    store
        .emit_card(
            &CardAuthorScope::Host,
            &authoring,
            CardIds {
                card_id: WS_EVIDENCE_CARD_ID.to_string(),
                revision_id: WS_EVIDENCE_REVISION_ID.to_string(),
            },
            1_797_439_850_617,
        )
        .expect("emit evidence card");
    let snapshot = store.snapshot().expect("snapshot seeded store");
    store.close_clean().expect("close seeded store");
    (snapshot.record_id, snapshot.seq)
}

fn seed_thread_card(sandbox: &Sandbox) -> (String, u64) {
    fs::create_dir_all(&sandbox.home).expect("create temp home");
    let store = Store::open(&sandbox.home.join("hub.db")).expect("open store for seeding");
    let base_ms = 1_797_439_860_617_i64;
    let authoring = CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "WS thread card".to_string(),
        body: WS_THREAD_CARD_BODY.to_string(),
        actions: Vec::new(),
        evidence: None,
    };
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &authoring,
            CardIds {
                card_id: WS_THREAD_CARD_ID.to_string(),
                revision_id: WS_THREAD_REVISION_ID.to_string(),
            },
            base_ms,
        )
        .expect("emit thread card");
    let mut fields = BTreeMap::new();
    fields.insert("marker".to_string(), json!("unknown-event-marker"));
    let seq = store
        .append_event(NewEvent {
            event_type: "future_unknown_event".to_string(),
            actor: EventActor {
                kind: ActorKind::Host,
            },
            created_at_ms: base_ms + 1,
            refs: EventRefs {
                card_id: Some(WS_THREAD_CARD_ID.to_string()),
                ..EventRefs::default()
            },
            payload: EventPayload::from_fields(fields),
        })
        .expect("append unknown event");
    assert_eq!(seq, 2);
    let snapshot = store.snapshot().expect("snapshot seeded store");
    store.close_clean().expect("close seeded store");
    (snapshot.record_id, snapshot.seq)
}

#[derive(Debug, Clone)]
struct HubInfo {
    token: String,
    port: u16,
}

struct HubGuard {
    child: Option<Child>,
}

impl Drop for HubGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            terminate_child(&mut child);
        }
    }
}

#[cfg(unix)]
fn terminate_child(child: &mut Child) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    let pid = Pid::from_raw(child.id() as i32);
    let _ = kill(pid, Signal::SIGTERM);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(unix))]
fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn read_pipe<R: Read>(pipe: Option<R>) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut out);
    }
    out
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

    fn assert_no_cors(&self) {
        assert_no_cors_headers(&self.headers);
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

fn assert_no_cors_headers(headers: &[(String, String)]) {
    for (name, value) in headers {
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

fn base_ws_headers(info: &HubInfo) -> HeaderList {
    vec![host_header(info), auth_header(info)]
}

fn fetch_snapshot_identity(info: &HubInfo) -> (String, u64) {
    let response = http_request(
        info.port,
        "GET",
        "/api/snapshot",
        &base_ws_headers(info),
        &[],
    );
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/snapshot, body: {}",
        response.body_text()
    );
    response.assert_no_cors();
    response.assert_no_secret(&info.token);
    let value = response.json();
    let record_id = value["recordId"]
        .as_str()
        .expect("snapshot recordId must be a string")
        .to_string();
    let seq = value["seq"]
        .as_u64()
        .expect("snapshot seq must be an unsigned integer");
    (record_id, seq)
}

fn command_id(index: u64) -> String {
    format!("0190d8f0-0000-7000-8000-{index:012x}")
}

fn stream_id(index: u64) -> String {
    format!("0190d8f0-0000-7000-8000-{index:012x}")
}

fn base64_char(index: u8) -> char {
    match index {
        0..=25 => char::from(b'A' + index),
        26..=51 => char::from(b'a' + index - 26),
        52..=61 => char::from(b'0' + index - 52),
        62 => '+',
        63 => '/',
        _ => unreachable!("base64 index out of range"),
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(base64_char(((triple >> 18) & 0x3f) as u8));
        out.push(base64_char(((triple >> 12) & 0x3f) as u8));
        if chunk.len() > 1 {
            out.push(base64_char(((triple >> 6) & 0x3f) as u8));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(base64_char((triple & 0x3f) as u8));
        } else {
            out.push('=');
        }
    }
    out
}

fn post_command(info: &HubInfo, command_id: &str, hub_name: &str) -> HttpResponse {
    let body = json!({
        "commandId": command_id,
        "command": {
            "type": "set_hub_name",
            "content": { "hubName": hub_name },
        },
    })
    .to_string();
    let headers = vec![
        host_header(info),
        auth_header(info),
        header("Content-Type", "application/json"),
    ];
    http_request(
        info.port,
        "POST",
        "/api/commands",
        &headers,
        body.as_bytes(),
    )
}

fn assert_command_ok(response: &HttpResponse, command_id: &str, token: &str) {
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/commands, body: {}",
        response.body_text()
    );
    response.assert_no_cors();
    response.assert_no_secret(token);
    let value = response.json();
    assert_eq!(value["commandId"], json!(command_id));
}

fn assert_no_secrets(text: &str, token: &str, home: &Path) {
    assert!(!text.contains(token), "frame leaked token: {text}");
    let home_text = home.to_string_lossy().into_owned();
    assert!(
        !text.contains(home_text.as_str()),
        "frame leaked home path: {text}"
    );
    for forbidden in ["hub.db", "sqlite", "Bearer "] {
        assert!(
            !text.contains(forbidden),
            "frame leaked sensitive detail {forbidden:?}: {text}"
        );
    }
    let lower = text.to_ascii_lowercase();
    for forbidden in ["select ", "insert ", "delete from", "drop table", "pragma "] {
        assert!(
            !lower.contains(forbidden),
            "frame leaked SQL detail {forbidden:?}: {text}"
        );
    }
}

fn assert_keys(value: &Value, expected: &[&str]) {
    let object = value
        .as_object()
        .unwrap_or_else(|| panic!("expected JSON object: {value}"));
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, expected, "unexpected JSON keys in {value}");
}

fn hello_frame(record_id: &str, after_seq: u64, protocol_version: &str) -> Value {
    json!({
        "kind": "hello",
        "protocolVersion": protocol_version,
        "recordId": record_id,
        "afterSeq": after_seq,
    })
}

fn subscribe_frame(stream_id: &str, session_id: &str) -> Value {
    json!({
        "kind": "subscribe_stream",
        "streamId": stream_id,
        "topic": { "kind": "session", "sessionId": session_id },
    })
}

fn unsubscribe_frame(stream_id: &str) -> Value {
    json!({
        "kind": "unsubscribe_stream",
        "streamId": stream_id,
    })
}

fn assert_welcome_frame(
    text: &str,
    value: &Value,
    record_id: &str,
    seq: u64,
    token: &str,
    home: &Path,
) {
    assert_no_secrets(text, token, home);
    assert_keys(value, &["kind", "protocolVersion", "recordId", "seq"]);
    assert_eq!(
        value,
        &json!({
            "kind": "welcome",
            "protocolVersion": PROTOCOL_VERSION,
            "recordId": record_id,
            "seq": seq,
        }),
        "unexpected welcome frame: {text}"
    );
}

fn assert_error_frame(
    text: &str,
    value: &Value,
    expected_code: &str,
    token: &str,
    home: &Path,
) -> String {
    assert_no_secrets(text, token, home);
    assert_keys(value, &["error", "kind"]);
    assert_eq!(value["kind"], json!("error"), "unexpected frame: {text}");
    let error = assert_error_object(value, expected_code, text);
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("error frame missing message: {text}"));
    assert_no_secrets(message, token, home);
    message.to_string()
}

fn assert_resync_frame(text: &str, value: &Value, expected_reason: &str, token: &str, home: &Path) {
    assert_no_secrets(text, token, home);
    assert_keys(value, &["kind", "reason"]);
    assert_eq!(
        value,
        &json!({ "kind": "resync_required", "reason": expected_reason }),
        "unexpected resync frame: {text}"
    );
}

fn assert_event_frame(
    text: &str,
    value: &Value,
    expected_seq: u64,
    token: &str,
    home: &Path,
) -> Value {
    assert_no_secrets(text, token, home);
    assert_keys(value, &["event", "kind"]);
    assert_eq!(value["kind"], json!("event"), "unexpected frame: {text}");
    let event = &value["event"];
    assert_keys(
        event,
        &["actor", "createdAt", "payload", "refs", "seq", "type"],
    );
    assert_eq!(
        event["seq"],
        json!(expected_seq),
        "expected event seq {expected_seq}: {text}"
    );
    event.clone()
}

fn read_event_frame_with_len(
    ws: &mut WsClient,
    expected_seq: u64,
    token: &str,
    home: &Path,
) -> (Value, usize) {
    let (text, value, frame_len) = ws.read_json_frame_with_len(WS_TIMEOUT);
    (
        assert_event_frame(&text, &value, expected_seq, token, home),
        frame_len,
    )
}

fn read_event_frame(ws: &mut WsClient, expected_seq: u64, token: &str, home: &Path) -> Value {
    let (event, _frame_len) = read_event_frame_with_len(ws, expected_seq, token, home);
    event
}

fn assert_seed_event(event: &Value, seq: u64) {
    assert_eq!(event["type"], json!("seed_event"));
    assert_eq!(event["payload"]["index"], json!(seq - 1));
}

/// Asserts the startup personal-project seed event carrying only its safe
/// facts (ADR 0012); the generated project id is asserted non-empty.
fn assert_personal_project_event(event: &Value) {
    assert_eq!(event["type"], json!("project_created"));
    assert_eq!(event["actor"], json!({ "kind": "host" }));
    assert_eq!(
        event["payload"],
        json!({
            "key": "PERSONAL",
            "name": "Personal",
            "kind": "personal",
            "autonomy": "local_merge",
        })
    );
    assert!(
        event["refs"]["projectId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
}

fn assert_hub_name_event(event: &Value, expected_name: &str) {
    assert_eq!(event["type"], json!("hub_name_set"));
    assert_eq!(event["payload"], json!({ "hubName": expected_name }));
}

fn expect_error_frame(ws: &mut WsClient, expected_code: &str, token: &str, home: &Path) {
    let (text, value) = ws.read_json_frame(WS_TIMEOUT);
    let _ = assert_error_frame(&text, &value, expected_code, token, home);
}

fn ws_closed_log_present(home: &Path, request_id: &str) -> bool {
    for (_name, path) in log_file_entries(&home.join("logs")) {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if value.get("requestId").and_then(Value::as_str) == Some(request_id)
                && value.get("event").and_then(Value::as_str) == Some("ws_closed")
            {
                return true;
            }
        }
    }
    false
}

/// Waits until the server has closed the WebSocket transport.
///
/// The hub writes its `ws_closed` log line before dropping the upgraded
/// connection, so observing EOF on the client socket is a deterministic,
/// platform-independent signal that the log write has completed.
fn wait_for_ws_transport_close(ws: &mut WsClient) {
    loop {
        match ws.read_event(WS_TIMEOUT) {
            WsRead::Eof => return,
            WsRead::Timeout => panic!("timed out waiting for WebSocket transport close"),
            WsRead::Frame(WsFrame::Ping(payload)) => ws.send_pong(&payload),
            WsRead::Frame(WsFrame::Pong | WsFrame::Close { .. }) => {}
            WsRead::Frame(other) => {
                panic!("unexpected frame before WebSocket transport close: {other:?}")
            }
        }
    }
}

fn expect_resync_frame(ws: &mut WsClient, expected_reason: &str, token: &str, home: &Path) {
    let (text, value) = ws.read_json_frame(WS_TIMEOUT);
    assert_resync_frame(&text, &value, expected_reason, token, home);
}

fn expect_close_frame(ws: &mut WsClient, expected_code: u16, token: &str, home: &Path) -> String {
    loop {
        match ws.read_frame(WS_TIMEOUT) {
            WsFrame::Close { code, reason } => {
                assert_eq!(
                    code,
                    Some(expected_code),
                    "expected close code {expected_code}, got {code:?} with reason {reason:?}"
                );
                assert_no_secrets(&reason, token, home);
                return reason;
            }
            WsFrame::Ping(payload) => ws.send_pong(&payload),
            WsFrame::Pong => {}
            other => panic!("expected close frame with code {expected_code}, got {other:?}"),
        }
    }
}

struct WsUpgrade {
    status: u16,
    headers: HeaderList,
    client: Option<WsClient>,
}

fn connect_ws_with_target(port: u16, target: &str, headers: &[Header]) -> WsUpgrade {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, HTTP_TIMEOUT)
        .unwrap_or_else(|err| panic!("connect 127.0.0.1:{port}: {err}"));
    stream
        .set_read_timeout(Some(WS_TIMEOUT))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(WS_TIMEOUT))
        .expect("set write timeout");

    let ws_nonce = base64_encode(b"Tessik-WS-Smoke!");
    let mut request = format!("GET {target} HTTP/1.1\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("Upgrade: websocket\r\n");
    request.push_str("Connection: Upgrade\r\n");
    request.push_str(&format!("Sec-WebSocket-Key: {ws_nonce}\r\n"));
    request.push_str("Sec-WebSocket-Version: 13\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .unwrap_or_else(|err| panic!("write WebSocket upgrade request: {err}"));
    stream.flush().expect("flush WebSocket upgrade request");

    let mut reader = BufReader::new(stream);
    let mut response_head = Vec::new();
    loop {
        let mut line = Vec::new();
        let read = reader
            .read_until(b'\n', &mut line)
            .unwrap_or_else(|err| panic!("read upgrade response headers: {err}"));
        assert!(
            read > 0,
            "connection closed before upgrade response headers"
        );
        response_head.extend_from_slice(&line);
        if response_head.ends_with(b"\r\n\r\n") {
            break;
        }
        assert!(
            response_head.len() < 64 * 1024,
            "upgrade response headers too large"
        );
    }

    let head_text = String::from_utf8(response_head).expect("upgrade response headers utf8");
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
            .unwrap_or_else(|| panic!("malformed upgrade response header {line:?}"));
        response_headers.push((name.trim().to_string(), value.trim().to_string()));
    }

    let client = if status == 101 {
        Some(WsClient {
            reader,
            last_frame_len: 0,
        })
    } else {
        None
    };
    WsUpgrade {
        status,
        headers: response_headers,
        client,
    }
}

fn open_ws(port: u16, headers: &[Header]) -> WsClient {
    open_ws_with_target(port, "/ws", headers)
}

fn open_ws_with_target(port: u16, target: &str, headers: &[Header]) -> WsClient {
    let upgrade = connect_ws_with_target(port, target, headers);
    assert_eq!(
        upgrade.status, 101,
        "expected 101 Switching Protocols, got {} with headers {:?}",
        upgrade.status, upgrade.headers
    );
    assert_no_cors_headers(&upgrade.headers);
    upgrade
        .client
        .expect("101 upgrade must yield a WebSocket client")
}

#[derive(Debug)]
enum WsFrame {
    Text(String),
    Binary,
    Ping(Vec<u8>),
    Pong,
    Close { code: Option<u16>, reason: String },
    Other,
    Eof,
}

enum WsRead {
    Frame(WsFrame),
    Eof,
    Timeout,
}

struct WsClient {
    reader: BufReader<TcpStream>,
    last_frame_len: usize,
}

impl WsClient {
    fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let mask = [0x37u8, 0xfa, 0x21, 0x3d];
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | opcode);
        if payload.len() < 126 {
            frame.push(0x80 | payload.len() as u8);
        } else if payload.len() <= usize::from(u16::MAX) {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (index, byte) in payload.iter().enumerate() {
            frame.push(byte ^ mask[index % 4]);
        }
        let stream = self.reader.get_mut();
        stream.write_all(&frame)?;
        stream.flush()
    }

    fn send_text(&mut self, value: &Value) {
        let text = value.to_string();
        self.send_text_str(&text);
    }

    fn send_text_str(&mut self, text: &str) {
        self.write_frame(0x1, text.as_bytes())
            .expect("send text frame");
    }

    #[allow(dead_code)]
    fn send_ping(&mut self, payload: &[u8]) {
        self.write_frame(0x9, payload).expect("send ping frame");
    }

    fn send_pong(&mut self, payload: &[u8]) {
        self.write_frame(0xA, payload).expect("send pong frame");
    }

    fn send_close(&mut self, code: u16, reason: &str) -> std::io::Result<()> {
        let mut payload = Vec::with_capacity(2 + reason.len());
        payload.extend_from_slice(&code.to_be_bytes());
        payload.extend_from_slice(reason.as_bytes());
        self.write_frame(0x8, &payload)
    }

    fn read_exact_payload(&mut self, buf: &mut [u8]) {
        if let Err(err) = self.reader.read_exact(buf) {
            panic!("failed reading WebSocket frame: {err}");
        }
    }

    fn read_event(&mut self, timeout: Duration) -> WsRead {
        self.reader
            .get_ref()
            .set_read_timeout(Some(timeout))
            .expect("set WebSocket read timeout");

        let mut head = [0u8; 2];
        if let Err(err) = self.reader.read_exact(&mut head) {
            return match err.kind() {
                std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::BrokenPipe => WsRead::Eof,
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => WsRead::Timeout,
                _ => panic!("reading WebSocket frame header: {err}"),
            };
        }

        let fin = head[0] & 0x80 != 0;
        let opcode = head[0] & 0x0f;
        let masked = head[1] & 0x80 != 0;
        let length_code = head[1] & 0x7f;
        let length: u64 = match length_code {
            0..=125 => u64::from(length_code),
            126 => {
                let mut bytes = [0u8; 2];
                self.read_exact_payload(&mut bytes);
                u64::from(u16::from_be_bytes(bytes))
            }
            127 => {
                let mut bytes = [0u8; 8];
                self.read_exact_payload(&mut bytes);
                u64::from_be_bytes(bytes)
            }
            _ => unreachable!(),
        };
        assert!(
            length <= 64 * 1024 * 1024,
            "server frame length {length} is too large for the smoke client"
        );
        let mask = if masked {
            let mut bytes = [0u8; 4];
            self.read_exact_payload(&mut bytes);
            Some(bytes)
        } else {
            None
        };
        let frame_len = usize::try_from(length).expect("frame length fits usize");
        self.last_frame_len = frame_len;
        let mut payload = vec![0u8; frame_len];
        if !payload.is_empty() {
            self.read_exact_payload(&mut payload);
        }
        if let Some(mask) = mask {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        assert!(
            fin,
            "fragmented server frames are not supported by the smoke client"
        );

        let frame = match opcode {
            0x1 => WsFrame::Text(String::from_utf8(payload).expect("text frame must be UTF-8")),
            0x2 => WsFrame::Binary,
            0x8 => {
                if payload.is_empty() {
                    WsFrame::Close {
                        code: None,
                        reason: String::new(),
                    }
                } else if payload.len() < 2 {
                    panic!("close frame payload must be empty or at least two bytes");
                } else {
                    let code = u16::from_be_bytes([payload[0], payload[1]]);
                    let reason = String::from_utf8(payload[2..].to_vec())
                        .expect("close reason must be UTF-8");
                    WsFrame::Close {
                        code: Some(code),
                        reason,
                    }
                }
            }
            0x9 => WsFrame::Ping(payload),
            0xA => WsFrame::Pong,
            _ => WsFrame::Other,
        };
        WsRead::Frame(frame)
    }

    fn read_frame(&mut self, timeout: Duration) -> WsFrame {
        match self.read_event(timeout) {
            WsRead::Frame(frame) => frame,
            WsRead::Eof => WsFrame::Eof,
            WsRead::Timeout => panic!("timed out waiting for WebSocket frame"),
        }
    }

    fn read_json_frame(&mut self, timeout: Duration) -> (String, Value) {
        let (text, value, _frame_len) = self.read_json_frame_with_len(timeout);
        (text, value)
    }

    fn read_json_frame_with_len(&mut self, timeout: Duration) -> (String, Value, usize) {
        loop {
            match self.read_frame(timeout) {
                WsFrame::Text(text) => {
                    let frame_len = self.last_frame_len;
                    let value = serde_json::from_str(&text)
                        .unwrap_or_else(|err| panic!("server frame is not JSON ({err}): {text}"));
                    return (text, value, frame_len);
                }
                WsFrame::Ping(payload) => self.send_pong(&payload),
                WsFrame::Pong => {}
                other => panic!("expected server text frame, got {other:?}"),
            }
        }
    }

    fn expect_no_frame_for(&mut self, duration: Duration) {
        let deadline = Instant::now() + duration;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            match self.read_event(remaining) {
                WsRead::Timeout => return,
                WsRead::Frame(WsFrame::Ping(payload)) => self.send_pong(&payload),
                WsRead::Frame(WsFrame::Pong) => {}
                WsRead::Frame(frame) => panic!("unexpected WebSocket frame: {frame:?}"),
                WsRead::Eof => panic!("WebSocket closed unexpectedly"),
            }
        }
    }
}

fn assert_accepted_hello(
    info: &HubInfo,
    headers: &[Header],
    record_id: &str,
    seq: u64,
    home: &Path,
) {
    let mut ws = open_ws(info.port, headers);
    ws.send_text(&hello_frame(record_id, seq, PROTOCOL_VERSION));
    let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
    assert_welcome_frame(&text, &welcome, record_id, seq, &info.token, home);
    ws.send_close(WS_CLOSE_NORMAL, "done")
        .expect("send close frame");
}

fn expect_upgrade_close(info: &HubInfo, headers: &[Header], expected_code: u16, home: &Path) {
    let mut ws = open_ws(info.port, headers);
    let _ = expect_close_frame(&mut ws, expected_code, &info.token, home);
}

#[test]
fn auth_host_and_origin_upgrade_rules_close_with_4401_or_4403() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    fs::create_dir_all(&sandbox.home).expect("create home");
    fs::write(
        sandbox.home.join("config.toml"),
        "hub_name = \"WS Hub\"\ndev_origin = \"http://localhost:3000\"\n",
    )
    .expect("write config.toml");
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let host = host_header(&info);
    let bearer = auth_header(&info);
    let home = sandbox.home.as_path();

    let (record_id, seq) = fetch_snapshot_identity(&info);

    // Accepted forms complete the hello/welcome handshake.
    assert_accepted_hello(
        &info,
        &[host.clone(), bearer.clone()],
        &record_id,
        seq,
        home,
    );
    for allowed_origin in [
        "tauri://localhost",
        "http://tauri.localhost",
        "http://localhost:3000",
    ] {
        let mut headers = base_ws_headers(&info);
        headers.push(header("Origin", allowed_origin));
        assert_accepted_hello(&info, &headers, &record_id, seq, home);
    }

    // Auth failures upgrade and then close 4401 without an error frame.
    let wrong_token = "Bearer wrong-token";
    let wrong_scheme = format!("Token {}", info.token);
    let lowercase_bearer = format!("bearer {}", info.token);
    let no_space = format!("Bearer{}", info.token);
    let trailing_extra = format!("Bearer {} extra", info.token);
    let auth_cases: Vec<HeaderList> = vec![
        vec![host.clone()],
        vec![host.clone(), header("Authorization", wrong_token)],
        vec![host.clone(), header("Authorization", &wrong_scheme)],
        vec![host.clone(), header("Authorization", &lowercase_bearer)],
        vec![host.clone(), header("Authorization", &no_space)],
        vec![host.clone(), header("Authorization", "Bearer")],
        vec![host.clone(), header("Authorization", "Bearer ")],
        vec![host.clone(), header("Authorization", &trailing_extra)],
        vec![host.clone(), bearer.clone(), bearer.clone()],
        vec![
            host.clone(),
            bearer.clone(),
            header("Authorization", "Bearer wrong-token"),
        ],
    ];
    for headers in &auth_cases {
        expect_upgrade_close(&info, headers, WS_CLOSE_UNAUTHORIZED, home);
    }

    // Host/origin failures upgrade and then close 4403 without an error frame.
    let other_port = info.port.wrapping_add(1).max(1);
    let localhost_host = format!("localhost:{}", info.port);
    let wrong_port_host = format!("127.0.0.1:{other_port}");
    let forbidden_cases: Vec<HeaderList> = vec![
        vec![header("Host", &localhost_host), bearer.clone()],
        vec![header("Host", &wrong_port_host), bearer.clone()],
        vec![bearer.clone()],
        vec![host.clone(), host.clone(), bearer.clone()],
        vec![
            host.clone(),
            bearer.clone(),
            header("Origin", "http://evil.example"),
        ],
        vec![
            host.clone(),
            bearer.clone(),
            header("Origin", "http://localhost:3000/"),
        ],
        vec![
            host.clone(),
            bearer.clone(),
            header("Origin", "http://localhost:3001"),
        ],
        vec![
            host.clone(),
            bearer.clone(),
            header("Origin", "tauri://localhost"),
            header("Origin", "tauri://localhost"),
        ],
        vec![
            host.clone(),
            bearer.clone(),
            header("Origin", "tauri://localhost"),
            header("Origin", "http://tauri.localhost"),
        ],
        // Host and origin are checked before auth.
        vec![host.clone(), header("Origin", "http://evil.example")],
        vec![header("Host", &localhost_host)],
    ];
    for headers in &forbidden_cases {
        expect_upgrade_close(&info, headers, WS_CLOSE_FORBIDDEN, home);
    }

    drop(guard);
}

#[test]
fn hello_handshake_welcome_and_resync_close_codes() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let home = sandbox.home.as_path();
    let (record_id, seq) = fetch_snapshot_identity(&info);
    assert_eq!(seq, 1);

    // Exact matching version, cursor at current seq.
    {
        let mut ws = open_ws(info.port, &base_ws_headers(&info));
        ws.send_text(&hello_frame(&record_id, seq, PROTOCOL_VERSION));
        let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
        assert_welcome_frame(&text, &welcome, &record_id, seq, &info.token, home);
        ws.expect_no_frame_for(Duration::from_millis(150));
        ws.send_close(WS_CLOSE_NORMAL, "done").expect("send close");
    }

    // Minor version differences are additive, only the major version matters.
    {
        let mut ws = open_ws(info.port, &base_ws_headers(&info));
        ws.send_text(&hello_frame(&record_id, seq, "1.9.0"));
        let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
        assert_welcome_frame(&text, &welcome, &record_id, seq, &info.token, home);
        ws.send_close(WS_CLOSE_NORMAL, "done").expect("send close");
    }

    // Protocol major mismatch or unparseable version -> protocol_incompatible, 4400.
    for version in ["2.0.0", "0.9.9", "not-a-version", "1.0"] {
        let mut ws = open_ws(info.port, &base_ws_headers(&info));
        ws.send_text(&hello_frame(&record_id, seq, version));
        let (text, value) = ws.read_json_frame(WS_TIMEOUT);
        let message = assert_error_frame(&text, &value, "protocol_incompatible", &info.token, home);
        assert!(
            message.contains(PROTOCOL_VERSION),
            "protocol_incompatible message must include Hub protocol version: {message}"
        );
        let _ = expect_close_frame(&mut ws, WS_CLOSE_PROTOCOL_INCOMPATIBLE, &info.token, home);
    }

    // Record mismatch -> resync_required record_mismatch, normal close 1000.
    let mut wrong_record_hello = hello_frame(&record_id, seq, PROTOCOL_VERSION);
    wrong_record_hello["recordId"] = json!("0190d8f0-0000-7000-8000-000000000bad");
    let mut missing_record_hello = hello_frame(&record_id, seq, PROTOCOL_VERSION);
    let _ = missing_record_hello
        .as_object_mut()
        .expect("hello object")
        .remove("recordId");
    let mut empty_record_hello = hello_frame(&record_id, seq, PROTOCOL_VERSION);
    empty_record_hello["recordId"] = json!("");
    for hello in [wrong_record_hello, missing_record_hello, empty_record_hello] {
        let mut ws = open_ws(info.port, &base_ws_headers(&info));
        ws.send_text(&hello);
        expect_resync_frame(&mut ws, "record_mismatch", &info.token, home);
        let _ = expect_close_frame(&mut ws, WS_CLOSE_NORMAL, &info.token, home);
    }

    // Malformed, missing, negative, or overflow afterSeq -> invalid_cursor, 1000.
    let mut missing_after = hello_frame(&record_id, seq, PROTOCOL_VERSION);
    let _ = missing_after
        .as_object_mut()
        .expect("hello object")
        .remove("afterSeq");
    let mut negative_after = hello_frame(&record_id, seq, PROTOCOL_VERSION);
    negative_after["afterSeq"] = json!(-1);
    let mut overflow_after = hello_frame(&record_id, seq, PROTOCOL_VERSION);
    overflow_after["afterSeq"] = json!(9_007_199_254_740_992_u64);
    let mut string_after = hello_frame(&record_id, seq, PROTOCOL_VERSION);
    string_after["afterSeq"] = json!("not-a-number");
    for hello in [missing_after, negative_after, overflow_after, string_after] {
        let mut ws = open_ws(info.port, &base_ws_headers(&info));
        ws.send_text(&hello);
        expect_resync_frame(&mut ws, "invalid_cursor", &info.token, home);
        let _ = expect_close_frame(&mut ws, WS_CLOSE_NORMAL, &info.token, home);
    }

    // Cursor ahead of the current snapshot -> cursor_out_of_range, 1000.
    {
        let mut ws = open_ws(info.port, &base_ws_headers(&info));
        ws.send_text(&hello_frame(&record_id, seq + 1, PROTOCOL_VERSION));
        expect_resync_frame(&mut ws, "cursor_out_of_range", &info.token, home);
        let _ = expect_close_frame(&mut ws, WS_CLOSE_NORMAL, &info.token, home);
    }

    drop(guard);
}

#[test]
fn catchup_replay_live_handoff_reconnect_and_concurrent_commands() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (store_record_id, store_seq) = sandbox.seed_events(300);
    assert_eq!(store_seq, 300);
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let home = sandbox.home.as_path();
    let (record_id, seq) = fetch_snapshot_identity(&info);
    assert_eq!(record_id, store_record_id);
    assert_eq!(seq, 301);

    // 1. Initial catch-up of 300 events spans more than one 256-event batch,
    // then a concurrent command commits during the replay/live handoff.
    {
        let mut ws = open_ws(info.port, &base_ws_headers(&info));
        ws.send_text(&hello_frame(&record_id, 0, PROTOCOL_VERSION));
        let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
        assert_welcome_frame(&text, &welcome, &record_id, 301, &info.token, home);

        let info_for_thread = info.clone();
        let live_command_id = command_id(1);
        let live_command_id_for_thread = live_command_id.clone();
        let sender = std::thread::spawn(move || {
            post_command(&info_for_thread, &live_command_id_for_thread, "Live")
        });

        for expected_seq in 1..=300_u64 {
            let event = read_event_frame(&mut ws, expected_seq, &info.token, home);
            assert_seed_event(&event, expected_seq);
        }

        // The startup personal-project seed follows the pre-seeded events.
        let personal = read_event_frame(&mut ws, 301, &info.token, home);
        assert_personal_project_event(&personal);

        let response = sender.join().expect("command sender thread");
        assert_command_ok(&response, &live_command_id, &info.token);

        let event = read_event_frame(&mut ws, 302, &info.token, home);
        assert_hub_name_event(&event, "Live");
        ws.expect_no_frame_for(Duration::from_millis(200));
        ws.send_close(WS_CLOSE_NORMAL, "done").expect("send close");
    }

    // 2. Reconnect with a cursor in the middle: replay from cursor + 1, then
    // receive the next live event exactly once.
    {
        let mut ws = open_ws(info.port, &base_ws_headers(&info));
        ws.send_text(&hello_frame(&record_id, 150, PROTOCOL_VERSION));
        let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
        assert_welcome_frame(&text, &welcome, &record_id, 302, &info.token, home);

        for expected_seq in 151..=302_u64 {
            let event = read_event_frame(&mut ws, expected_seq, &info.token, home);
            if expected_seq <= 300 {
                assert_seed_event(&event, expected_seq);
            } else if expected_seq == 301 {
                assert_personal_project_event(&event);
            } else {
                assert_hub_name_event(&event, "Live");
            }
        }

        let reconnect_command_id = command_id(2);
        let response = post_command(&info, &reconnect_command_id, "AfterReconnect");
        assert_command_ok(&response, &reconnect_command_id, &info.token);
        let event = read_event_frame(&mut ws, 303, &info.token, home);
        assert_hub_name_event(&event, "AfterReconnect");
        ws.expect_no_frame_for(Duration::from_millis(200));
        ws.send_close(WS_CLOSE_NORMAL, "done").expect("send close");
    }

    // 3. Concurrent commands broadcast in ascending gap-free seq order.
    {
        let mut ws = open_ws(info.port, &base_ws_headers(&info));
        ws.send_text(&hello_frame(&record_id, 303, PROTOCOL_VERSION));
        let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
        assert_welcome_frame(&text, &welcome, &record_id, 303, &info.token, home);

        const CONCURRENT_COMMANDS: usize = 8;
        let barrier = Arc::new(Barrier::new(CONCURRENT_COMMANDS));
        let mut handles = Vec::with_capacity(CONCURRENT_COMMANDS);
        for index in 0..CONCURRENT_COMMANDS {
            let info = info.clone();
            let barrier = Arc::clone(&barrier);
            let command_id = command_id(100 + index as u64);
            let hub_name = format!("Concurrent-{index}");
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let response = post_command(&info, &command_id, &hub_name);
                (command_id, hub_name, response)
            }));
        }

        let mut names_by_seq = BTreeMap::new();
        let mut expected_names = BTreeSet::new();
        for expected_seq in 304..=(303 + CONCURRENT_COMMANDS as u64) {
            let event = read_event_frame(&mut ws, expected_seq, &info.token, home);
            assert_eq!(event["type"], json!("hub_name_set"));
            let name = event["payload"]["hubName"]
                .as_str()
                .expect("hub name event payload must contain hubName")
                .to_string();
            assert!(
                names_by_seq.insert(expected_seq, name.clone()).is_none(),
                "duplicate seq {expected_seq}"
            );
            expected_names.insert(format!("Concurrent-{}", expected_seq - 304));
        }
        assert_eq!(
            names_by_seq.values().cloned().collect::<BTreeSet<_>>(),
            expected_names
        );
        for expected_name in &expected_names {
            assert_eq!(
                names_by_seq
                    .values()
                    .filter(|name| *name == expected_name)
                    .count(),
                1
            );
        }

        for handle in handles {
            let (command_id, _hub_name, response) = handle.join().expect("command thread");
            assert_command_ok(&response, &command_id, &info.token);
        }

        ws.expect_no_frame_for(Duration::from_millis(200));
        ws.send_close(WS_CLOSE_NORMAL, "done").expect("send close");
    }

    drop(guard);
}

#[test]
fn stream_subscription_limits_topics_and_nonfatal_errors() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let home = sandbox.home.as_path();
    let (record_id, seq) = fetch_snapshot_identity(&info);
    let token = info.token.as_str();

    let mut ws = open_ws(info.port, &base_ws_headers(&info));

    // Frames before hello other than hello are non-fatal invalid_command errors.
    ws.send_text(&subscribe_frame(&stream_id(900), "session-early"));
    expect_error_frame(&mut ws, "invalid_command", token, home);

    ws.send_text(&hello_frame(&record_id, seq, PROTOCOL_VERSION));
    let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
    assert_welcome_frame(&text, &welcome, &record_id, seq, token, home);

    // Malformed and unknown frames after hello are also non-fatal.
    ws.send_text(&json!({ "kind": "unknown_frame" }));
    expect_error_frame(&mut ws, "invalid_command", token, home);
    ws.send_text_str("{not json");
    expect_error_frame(&mut ws, "invalid_command", token, home);
    ws.send_text(&hello_frame(&record_id, seq, PROTOCOL_VERSION));
    expect_error_frame(&mut ws, "invalid_command", token, home);

    // Subscribe one stream, then duplicate it.
    let first_id = stream_id(1);
    ws.send_text(&subscribe_frame(&first_id, "session-1"));
    ws.send_text(&subscribe_frame(&first_id, "session-1"));
    expect_error_frame(&mut ws, "conflict", token, home);

    // Unknown or malformed topic kinds.
    ws.send_text(&json!({
        "kind": "subscribe_stream",
        "streamId": stream_id(2),
        "topic": { "kind": "card", "cardId": "card-1" },
    }));
    expect_error_frame(&mut ws, "unsupported_topic", token, home);
    ws.send_text(&json!({
        "kind": "subscribe_stream",
        "streamId": stream_id(3),
        "topic": {},
    }));
    expect_error_frame(&mut ws, "unsupported_topic", token, home);

    // Malformed or empty streamIds on both subscribe and unsubscribe.
    ws.send_text(&json!({
        "kind": "subscribe_stream",
        "streamId": "",
        "topic": { "kind": "session", "sessionId": "session-1" },
    }));
    expect_error_frame(&mut ws, "invalid_command", token, home);
    ws.send_text(&json!({
        "kind": "subscribe_stream",
        "topic": { "kind": "session", "sessionId": "session-1" },
    }));
    expect_error_frame(&mut ws, "invalid_command", token, home);
    ws.send_text(&json!({
        "kind": "unsubscribe_stream",
        "streamId": "",
    }));
    expect_error_frame(&mut ws, "invalid_command", token, home);
    ws.send_text(&json!({ "kind": "unsubscribe_stream" }));
    expect_error_frame(&mut ws, "invalid_command", token, home);

    // Unsubscribing an unknown stream is not_found.
    ws.send_text(&unsubscribe_frame(&stream_id(999)));
    expect_error_frame(&mut ws, "not_found", token, home);

    // Fill the remaining slots to reach MAX_STREAM_SUBSCRIPTIONS.
    let max_streams = MAX_STREAM_SUBSCRIPTIONS as u64;
    for index in 2..=max_streams {
        ws.send_text(&subscribe_frame(
            &stream_id(index),
            &format!("session-{index}"),
        ));
    }
    // One more distinct subscription is over the limit.
    ws.send_text(&subscribe_frame(
        &stream_id(max_streams + 1),
        "session-over-limit",
    ));
    expect_error_frame(&mut ws, "subscription_limit", token, home);

    // Removing an active stream frees a slot, so it can be subscribed again.
    ws.send_text(&unsubscribe_frame(&first_id));
    ws.send_text(&subscribe_frame(&first_id, "session-1"));
    ws.send_text(&subscribe_frame(
        &stream_id(max_streams + 2),
        "session-over-limit-2",
    ));
    expect_error_frame(&mut ws, "subscription_limit", token, home);

    // The connection is still usable after every non-fatal error.
    ws.send_text(&unsubscribe_frame(&stream_id(9999)));
    expect_error_frame(&mut ws, "not_found", token, home);

    ws.send_close(WS_CLOSE_NORMAL, "done").expect("send close");
    drop(guard);
}

#[test]
fn oversized_frame_is_rejected_with_1009_and_hub_stays_healthy() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let home = sandbox.home.as_path();
    let (record_id, seq) = fetch_snapshot_identity(&info);

    let mut ws = open_ws(info.port, &base_ws_headers(&info));
    ws.send_text(&hello_frame(&record_id, seq, PROTOCOL_VERSION));
    let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
    assert_welcome_frame(&text, &welcome, &record_id, seq, &info.token, home);

    let oversized = vec![b'a'; MAX_WS_FRAME_BYTES + 1];
    let _ = ws.write_frame(0x1, &oversized);

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for oversized frame rejection"
        );
        match ws.read_event(remaining) {
            WsRead::Frame(WsFrame::Close { code, reason }) => {
                assert_eq!(
                    code,
                    Some(WS_CLOSE_MESSAGE_TOO_BIG),
                    "expected close 1009, got {code:?} with reason {reason:?}"
                );
                assert_no_secrets(&reason, &info.token, home);
                break;
            }
            WsRead::Frame(WsFrame::Ping(payload)) => ws.send_pong(&payload),
            WsRead::Eof => break,
            WsRead::Timeout => continue,
            WsRead::Frame(other) => {
                panic!("expected close 1009 after oversized frame, got {other:?}")
            }
        }
    }

    // The Hub keeps serving HTTP and new WebSocket connections.
    let meta = http_request(info.port, "GET", "/api/meta", &[host_header(&info)], &[]);
    assert_eq!(meta.status, 200);
    meta.assert_no_cors();

    let mut fresh = open_ws(info.port, &base_ws_headers(&info));
    fresh.send_text(&hello_frame(&record_id, seq, PROTOCOL_VERSION));
    let (text, welcome) = fresh.read_json_frame(WS_TIMEOUT);
    assert_welcome_frame(&text, &welcome, &record_id, seq, &info.token, home);
    fresh
        .send_close(WS_CLOSE_NORMAL, "done")
        .expect("send close");

    drop(guard);
}

#[test]
fn keepalive_pings_close_missed_pongs_and_stay_open_when_ponged() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let mut cmd = sandbox.command();
    cmd.env(PING_INTERVAL_ENV, "100");
    let (guard, info) = spawn_hub(cmd, &sandbox.home);
    let home = sandbox.home.as_path();
    let (record_id, seq) = fetch_snapshot_identity(&info);

    // Connection that never pongs: observe pings, then closure after two
    // consecutive missed pongs.
    {
        let mut ws = open_ws(info.port, &base_ws_headers(&info));
        ws.send_text(&hello_frame(&record_id, seq, PROTOCOL_VERSION));
        let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
        assert_welcome_frame(&text, &welcome, &record_id, seq, &info.token, home);

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut pings = 0_usize;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "server did not close after missed pongs (saw {pings} pings)"
            );
            match ws.read_event(remaining) {
                WsRead::Frame(WsFrame::Ping(_payload)) => {
                    pings += 1;
                    // Deliberately do not answer.
                }
                WsRead::Frame(WsFrame::Close { reason, .. }) => {
                    assert_no_secrets(&reason, &info.token, home);
                    break;
                }
                WsRead::Eof => break,
                WsRead::Timeout => continue,
                WsRead::Frame(other) => {
                    panic!("unexpected frame while waiting for missed-pong close: {other:?}")
                }
            }
        }
        assert!(
            pings >= MAX_MISSED_PONGS as usize,
            "expected at least {MAX_MISSED_PONGS} missed-pong pings before close, saw {pings}"
        );
    }

    // Connection that answers every ping stays open across multiple intervals.
    {
        let mut ws = open_ws(info.port, &base_ws_headers(&info));
        ws.send_text(&hello_frame(&record_id, seq, PROTOCOL_VERSION));
        let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
        assert_welcome_frame(&text, &welcome, &record_id, seq, &info.token, home);

        let deadline = Instant::now() + Duration::from_secs(3);
        let required_pings = MAX_MISSED_PONGS as usize + 3;
        let mut pings = 0_usize;
        while pings < required_pings {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for server pings (saw {pings})"
            );
            match ws.read_event(remaining) {
                WsRead::Frame(WsFrame::Ping(payload)) => {
                    ws.send_pong(&payload);
                    pings += 1;
                }
                WsRead::Frame(WsFrame::Pong) => {}
                WsRead::Timeout => continue,
                WsRead::Eof => panic!("server closed despite timely pongs (saw {pings} pings)"),
                WsRead::Frame(other) => {
                    panic!("unexpected frame on ponging connection: {other:?}")
                }
            }
        }

        // Still live after multiple ping intervals: issue a command and receive
        // its durable event on the same socket.
        let keepalive_command_id = command_id(1);
        let response = post_command(&info, &keepalive_command_id, "Keepalive");
        assert_command_ok(&response, &keepalive_command_id, &info.token);
        let event = read_event_frame(&mut ws, seq + 1, &info.token, home);
        assert_hub_name_event(&event, "Keepalive");
        ws.send_close(WS_CLOSE_NORMAL, "done").expect("send close");
    }

    drop(guard);
}

#[test]
fn replay_over_one_mib_sends_every_event_in_contiguous_order() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    const EVENT_COUNT: usize = 8;
    const PAYLOAD_BYTES: usize = 160_000;
    let (store_record_id, store_seq) =
        sandbox.seed_events_with_payload_bytes(EVENT_COUNT, PAYLOAD_BYTES);
    assert_eq!(store_seq, EVENT_COUNT as u64);
    assert!(
        store_seq < MAX_REPLAY_BATCH_EVENTS as u64,
        "test must stay below the replay event-count batch limit"
    );
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let home = sandbox.home.as_path();
    let (record_id, seq) = fetch_snapshot_identity(&info);
    assert_eq!(record_id, store_record_id);
    assert_eq!(seq, store_seq + 1);

    let mut ws = open_ws(info.port, &base_ws_headers(&info));
    ws.send_text(&hello_frame(&record_id, 0, PROTOCOL_VERSION));
    let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
    assert_welcome_frame(&text, &welcome, &record_id, seq, &info.token, home);

    let mut total_frame_bytes = 0_usize;
    for expected_seq in 1..=seq {
        let (event, frame_len) =
            read_event_frame_with_len(&mut ws, expected_seq, &info.token, home);
        assert!(
            frame_len <= MAX_WS_FRAME_BYTES,
            "event seq {expected_seq} frame length {frame_len} exceeds {MAX_WS_FRAME_BYTES}"
        );
        total_frame_bytes += frame_len;
        if expected_seq <= store_seq {
            assert_seed_event(&event, expected_seq);
        } else {
            assert_personal_project_event(&event);
        }
    }
    assert!(
        total_frame_bytes > MAX_REPLAY_BATCH_BYTES,
        "replay frames totaled {total_frame_bytes} bytes (limit {MAX_REPLAY_BATCH_BYTES})"
    );
    ws.expect_no_frame_for(Duration::from_millis(150));
    ws.send_close(WS_CLOSE_NORMAL, "done").expect("send close");
    drop(guard);
}

#[test]
fn live_broadcast_lag_emits_gap_detected_resync_and_normal_close() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    // The replay payload exceeds loopback socket buffers so the Hub blocks in
    // replay while the client deliberately stops reading after welcome.
    const SEEDED_EVENTS: usize = 24;
    const REPLAY_PAD_BYTES: usize = 1_000_000;
    // Must exceed the Hub's broadcast publisher capacity (1024) so the
    // connection's receiver lags while replay is blocked.
    const LAGGING_COMMANDS: u64 = 1025;
    let (store_record_id, store_seq) =
        sandbox.seed_events_with_payload_bytes(SEEDED_EVENTS, REPLAY_PAD_BYTES);
    assert_eq!(store_seq, SEEDED_EVENTS as u64);
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let home = sandbox.home.as_path();
    let (record_id, seq) = fetch_snapshot_identity(&info);
    assert_eq!(record_id, store_record_id);
    assert_eq!(seq, store_seq + 1);

    let mut ws = open_ws(info.port, &base_ws_headers(&info));
    ws.send_text(&hello_frame(&record_id, 0, PROTOCOL_VERSION));
    let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
    assert_welcome_frame(&text, &welcome, &record_id, seq, &info.token, home);

    // Read no further frames: the Hub remains blocked writing replay frames,
    // so it cannot drain this connection's broadcast receiver while these
    // commits overflow the publisher ring.
    for index in 0..LAGGING_COMMANDS {
        let command_id = command_id(10_000 + index);
        let hub_name = format!("Gap-{index}");
        let response = post_command(&info, &command_id, &hub_name);
        assert_command_ok(&response, &command_id, &info.token);
    }

    let mut expected_seq = 1_u64;
    loop {
        let (text, value, frame_len) = ws.read_json_frame_with_len(WS_TIMEOUT);
        if value["kind"] == json!("event") {
            assert!(
                frame_len <= MAX_WS_FRAME_BYTES,
                "event seq {expected_seq} frame length {frame_len} exceeds {MAX_WS_FRAME_BYTES}"
            );
            let event = assert_event_frame(&text, &value, expected_seq, &info.token, home);
            if expected_seq <= store_seq {
                assert_seed_event(&event, expected_seq);
            } else {
                assert_personal_project_event(&event);
            }
            expected_seq += 1;
        } else {
            assert_resync_frame(&text, &value, "gap_detected", &info.token, home);
            break;
        }
    }
    assert_eq!(
        expected_seq,
        store_seq + 2,
        "all replay frames, seeded plus the personal-project seed, must arrive before the gap resync"
    );
    let _ = expect_close_frame(&mut ws, WS_CLOSE_NORMAL, &info.token, home);

    // The Hub keeps serving HTTP and fresh WebSocket connections.
    let meta = http_request(info.port, "GET", "/api/meta", &[host_header(&info)], &[]);
    assert_eq!(meta.status, 200);
    meta.assert_no_cors();

    let (fresh_record_id, fresh_seq) = fetch_snapshot_identity(&info);
    assert_eq!(fresh_record_id, record_id);
    assert_eq!(fresh_seq, store_seq + 1 + LAGGING_COMMANDS);
    let mut fresh = open_ws(info.port, &base_ws_headers(&info));
    fresh.send_text(&hello_frame(&fresh_record_id, fresh_seq, PROTOCOL_VERSION));
    let (text, welcome) = fresh.read_json_frame(WS_TIMEOUT);
    assert_welcome_frame(
        &text,
        &welcome,
        &fresh_record_id,
        fresh_seq,
        &info.token,
        home,
    );
    fresh
        .send_close(WS_CLOSE_NORMAL, "done")
        .expect("send close");

    drop(guard);
}

#[test]
fn card_evidence_never_rides_ws_event_frames() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (store_record_id, store_seq) = seed_evidence_card(&sandbox);
    assert_eq!(store_seq, 1);
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let home = sandbox.home.as_path();
    let (record_id, seq) = fetch_snapshot_identity(&info);
    assert_eq!(record_id, store_record_id);
    assert_eq!(seq, store_seq + 1);

    let mut ws = open_ws(info.port, &base_ws_headers(&info));
    ws.send_text(&hello_frame(&record_id, 0, PROTOCOL_VERSION));
    let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
    assert_welcome_frame(&text, &welcome, &record_id, seq, &info.token, home);
    let (event_text, event_value) = ws.read_json_frame(WS_TIMEOUT);
    let event = assert_event_frame(&event_text, &event_value, 1, &info.token, home);
    assert_eq!(event["type"], json!("card_created"));
    assert_keys(
        &event["payload"],
        &["cardId", "revisionId", "status", "title"],
    );
    assert_eq!(event["payload"]["cardId"], json!(WS_EVIDENCE_CARD_ID));
    assert_eq!(
        event["payload"]["revisionId"],
        json!(WS_EVIDENCE_REVISION_ID)
    );
    for forbidden in [
        WS_EVIDENCE_WHAT_CHANGED,
        WS_EVIDENCE_VERIFIED,
        WS_EVIDENCE_RISK,
        WS_EVIDENCE_NOT_DONE,
        WS_EVIDENCE_BODY,
        WS_EVIDENCE_BEFORE_ARTIFACT,
        WS_EVIDENCE_LOG_ARTIFACT,
        "\"evidence\"",
        "\"whatChanged\"",
        "\"pictures\"",
        "\"checks\"",
    ] {
        assert!(
            !event_text.contains(forbidden),
            "WS event frame leaked evidence content {forbidden:?}: {event_text}"
        );
    }
    // The startup personal-project seed replays right after the seeded event.
    let (seed_text, seed_value) = ws.read_json_frame(WS_TIMEOUT);
    let seed_event = assert_event_frame(&seed_text, &seed_value, store_seq + 1, &info.token, home);
    assert_personal_project_event(&seed_event);
    ws.expect_no_frame_for(Duration::from_millis(150));
    ws.send_close(WS_CLOSE_NORMAL, "done").expect("send close");

    drop(guard);
}

#[test]
fn card_reply_and_read_events_stream_live_with_compact_payloads() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let (store_record_id, store_seq) = seed_thread_card(&sandbox);
    assert_eq!(store_seq, 2);
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
    let home = sandbox.home.as_path();
    let (record_id, seq) = fetch_snapshot_identity(&info);
    assert_eq!(record_id, store_record_id);
    assert_eq!(seq, store_seq + 1);

    let mut ws = open_ws(info.port, &base_ws_headers(&info));
    ws.send_text(&hello_frame(&record_id, 0, PROTOCOL_VERSION));
    let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
    assert_welcome_frame(&text, &welcome, &record_id, seq, &info.token, home);

    let (created_text, created_value) = ws.read_json_frame(WS_TIMEOUT);
    let created = assert_event_frame(&created_text, &created_value, 1, &info.token, home);
    assert_eq!(created["type"], json!("card_created"));
    assert_keys(
        &created["payload"],
        &["cardId", "revisionId", "status", "title"],
    );
    assert_eq!(created["payload"]["cardId"], json!(WS_THREAD_CARD_ID));
    assert!(!created_text.contains(WS_THREAD_CARD_BODY));

    let (unknown_text, unknown_value) = ws.read_json_frame(WS_TIMEOUT);
    let unknown = assert_event_frame(&unknown_text, &unknown_value, 2, &info.token, home);
    assert_eq!(unknown["type"], json!("future_unknown_event"));
    assert_eq!(unknown["payload"]["marker"], json!("unknown-event-marker"));
    assert!(!unknown_text.contains(WS_THREAD_CARD_BODY));

    // The startup personal-project seed replays after the two seeded events.
    let (seed_text, seed_value) = ws.read_json_frame(WS_TIMEOUT);
    let seed_event = assert_event_frame(&seed_text, &seed_value, store_seq + 1, &info.token, home);
    assert_personal_project_event(&seed_event);

    let reply_body_text = "WS-THREAD-REPLY-BODY-SECRET";
    let reply_command = json!({
        "commandId": "0190d8f0-0000-7000-8000-000000000301",
        "command": {
            "type": "reply_to_card",
            "content": {
                "cardId": WS_THREAD_CARD_ID,
                "body": reply_body_text,
            },
        },
    })
    .to_string();
    let headers = vec![
        host_header(&info),
        auth_header(&info),
        header("Content-Type", "application/json"),
    ];
    let reply_response = http_request(
        info.port,
        "POST",
        "/api/commands",
        &headers,
        reply_command.as_bytes(),
    );
    assert_eq!(
        reply_response.status,
        200,
        "reply command failed: {}",
        reply_response.body_text()
    );
    reply_response.assert_no_cors();
    reply_response.assert_no_secret(&info.token);
    let reply_json = reply_response.json();
    assert_eq!(reply_json["result"]["type"], json!("card_replied"));
    let message_id = reply_json["result"]["content"]["messageId"]
        .as_str()
        .expect("messageId present")
        .to_string();

    let (reply_text, reply_value) = ws.read_json_frame(WS_TIMEOUT);
    let replied = assert_event_frame(&reply_text, &reply_value, 4, &info.token, home);
    assert_eq!(replied["type"], json!("card_replied"));
    assert_keys(&replied["payload"], &["cardId", "messageId", "status"]);
    assert_eq!(replied["payload"]["cardId"], json!(WS_THREAD_CARD_ID));
    assert_eq!(replied["payload"]["messageId"], json!(message_id));
    assert_eq!(replied["payload"]["status"], json!("open"));
    for forbidden in [
        reply_body_text,
        WS_THREAD_CARD_BODY,
        "\"body\"",
        "\"evidence\"",
        "\"thread\"",
    ] {
        assert!(
            !reply_text.contains(forbidden),
            "WS card_replied frame leaked {forbidden:?}: {reply_text}"
        );
    }

    let read_command = json!({
        "commandId": "0190d8f0-0000-7000-8000-000000000302",
        "command": {
            "type": "mark_card_read",
            "content": {
                "cardId": WS_THREAD_CARD_ID,
            },
        },
    })
    .to_string();
    let read_response = http_request(
        info.port,
        "POST",
        "/api/commands",
        &headers,
        read_command.as_bytes(),
    );
    assert_eq!(
        read_response.status,
        200,
        "mark read failed: {}",
        read_response.body_text()
    );
    read_response.assert_no_cors();
    read_response.assert_no_secret(&info.token);
    let read_json = read_response.json();
    assert_eq!(read_json["result"]["type"], json!("card_read"));
    assert_eq!(
        read_json["result"]["content"]["cardId"],
        json!(WS_THREAD_CARD_ID)
    );

    let (read_text, read_value) = ws.read_json_frame(WS_TIMEOUT);
    let read_event = assert_event_frame(&read_text, &read_value, 5, &info.token, home);
    assert_eq!(read_event["type"], json!("card_read"));
    assert_keys(&read_event["payload"], &["cardId", "status"]);
    assert_eq!(read_event["payload"]["cardId"], json!(WS_THREAD_CARD_ID));
    assert_eq!(read_event["payload"]["status"], json!("open"));
    for forbidden in [reply_body_text, WS_THREAD_CARD_BODY, "\"body\""] {
        assert!(
            !read_text.contains(forbidden),
            "WS card_read frame leaked {forbidden:?}: {read_text}"
        );
    }

    ws.expect_no_frame_for(Duration::from_millis(150));
    ws.send_close(WS_CLOSE_NORMAL, "done").expect("send close");

    drop(guard);
}

#[test]
fn error_frames_and_logs_never_leak_ws_sentinels_or_secrets() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let (guard, info) = spawn_hub(sandbox.command(), home);
    let (record_id, seq) = fetch_snapshot_identity(&info);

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

    let sentinels = SENTINELS.all(info.token.as_str());

    let debug_header = format!(
        "{internal_path} {sql_select} {sql_insert} {sql_pragma} {omp_stderr} {prompt} {tool_args} {tool_result} {transcript} {raw_frame}"
    );
    let headers = vec![
        host_header(&info),
        auth_header(&info),
        header("Origin", "tauri://localhost"),
        header("X-Api-Key", api_key),
        header("X-Debug", &debug_header),
        header(
            "X-Forwarded-Authorization",
            &format!("Bearer {bearer_token}"),
        ),
    ];
    let target = format!(
        "/ws?{query_key}={query_value}&prompt={prompt}&toolArgs={tool_args}&toolResult={tool_result}&transcript={transcript}&raw={raw_frame}&omp={omp_stderr}&apiKey={api_key}&sk={sk_token}"
    );

    let mut request_ids = BTreeSet::new();
    let expect_error =
        |ws: &mut WsClient, code: &str, expected_message: &str, context: &str| -> String {
            let (text, value) = ws.read_json_frame(WS_TIMEOUT);
            let message = assert_error_frame(&text, &value, code, &info.token, home);
            assert_eq!(
                message, expected_message,
                "{context}: unexpected error message in {text}"
            );
            for sentinel in sentinels.iter().copied() {
                assert!(
                    !text.contains(sentinel),
                    "{context}: error frame leaked sentinel {sentinel:?}: {text}"
                );
            }
            value["error"]["requestId"]
                .as_str()
                .unwrap_or_else(|| panic!("{context}: missing requestId in {text}"))
                .to_string()
        };

    let mut ws = open_ws_with_target(info.port, &target, &headers);

    // Pre-handshake frames carrying sentinels never echo into error frames.
    ws.send_text(&json!({
        "kind": "prompt",
        "prompt": prompt,
        "raw": raw_frame,
        "toolArgs": tool_args,
        "toolResult": tool_result,
        "transcript": transcript,
        "ompStderr": omp_stderr,
        "internalPath": internal_path,
        "sql": format!("{sql_select}; {sql_insert}; {sql_pragma}"),
        "bearer": bearer_token,
        "apiKey": api_key,
        "sk": sk_token,
    }));
    request_ids.insert(expect_error(
        &mut ws,
        "invalid_command",
        "expected hello frame",
        "pre-handshake unknown kind",
    ));

    ws.send_text_str(&format!("not-json {prompt} {raw_frame} {sql_select}"));
    request_ids.insert(expect_error(
        &mut ws,
        "invalid_command",
        "invalid frame",
        "pre-handshake invalid json",
    ));

    ws.write_frame(0x2, format!("{prompt} {raw_frame}").as_bytes())
        .expect("send binary frame with sentinels");
    request_ids.insert(expect_error(
        &mut ws,
        "invalid_command",
        "invalid frame",
        "pre-handshake binary frame",
    ));

    ws.send_text_str(&format!("\"{prompt} {transcript}\""));
    request_ids.insert(expect_error(
        &mut ws,
        "invalid_command",
        "invalid frame",
        "pre-handshake non-object json",
    ));

    ws.send_text(&hello_frame(&record_id, seq, PROTOCOL_VERSION));
    let (text, welcome) = ws.read_json_frame(WS_TIMEOUT);
    assert_welcome_frame(&text, &welcome, &record_id, seq, &info.token, home);

    // Post-handshake frames carrying sentinels never echo into error frames.
    ws.send_text(&hello_frame(&record_id, seq, PROTOCOL_VERSION));
    request_ids.insert(expect_error(
        &mut ws,
        "invalid_command",
        "unexpected hello frame",
        "post-handshake duplicate hello",
    ));

    ws.send_text(&json!({
        "kind": prompt,
        "streamId": transcript,
        "raw": raw_frame,
        "sql": sql_insert,
    }));
    request_ids.insert(expect_error(
        &mut ws,
        "invalid_command",
        "unknown client frame kind",
        "post-handshake unknown kind",
    ));

    ws.send_text_str(&format!("{{not-json {prompt} {raw_frame} {sql_pragma}"));
    request_ids.insert(expect_error(
        &mut ws,
        "invalid_command",
        "invalid frame",
        "post-handshake invalid json",
    ));

    ws.send_text(&json!({
        "kind": "unsubscribe_stream",
        "streamId": format!("{prompt}-{tool_result}"),
    }));
    request_ids.insert(expect_error(
        &mut ws,
        "not_found",
        "stream subscription not found",
        "unsubscribe unknown stream",
    ));

    ws.send_text(&json!({
        "kind": "subscribe_stream",
        "streamId": prompt,
        "topic": {"kind": raw_frame, "sessionId": transcript},
    }));
    request_ids.insert(expect_error(
        &mut ws,
        "unsupported_topic",
        "unsupported stream topic",
        "subscribe unsupported topic",
    ));

    ws.send_text(&json!({
        "kind": "subscribe_stream",
        "streamId": "   ",
        "topic": {"kind": "session", "sessionId": transcript},
    }));
    request_ids.insert(expect_error(
        &mut ws,
        "invalid_command",
        "streamId must not be empty",
        "subscribe empty streamId",
    ));

    // Subscribe with a sentinel stream id, then duplicate it and unsubscribe.
    ws.send_text(&json!({
        "kind": "subscribe_stream",
        "streamId": prompt,
        "topic": {"kind": "session", "sessionId": transcript},
    }));
    ws.send_text(&json!({
        "kind": "subscribe_stream",
        "streamId": prompt,
        "topic": {"kind": "session", "sessionId": transcript},
    }));
    request_ids.insert(expect_error(
        &mut ws,
        "conflict",
        "streamId already subscribed",
        "duplicate sentinel stream subscription",
    ));
    ws.send_text(&json!({
        "kind": "unsubscribe_stream",
        "streamId": prompt,
    }));
    ws.send_text(&json!({
        "kind": "unsubscribe_stream",
        "streamId": prompt,
    }));
    request_ids.insert(expect_error(
        &mut ws,
        "not_found",
        "stream subscription not found",
        "unsubscribe sentinel stream twice",
    ));

    ws.send_close(WS_CLOSE_NORMAL, "done").expect("send close");

    // A sentinel-laden protocol version still yields only the fixed envelope.
    let mut ws_protocol = open_ws_with_target(info.port, &target, &headers);
    ws_protocol.send_text(&hello_frame(
        &record_id,
        seq,
        &format!("bad-{prompt}-{raw_frame}"),
    ));
    request_ids.insert(expect_error(
        &mut ws_protocol,
        "protocol_incompatible",
        &format!("protocol version incompatible; Hub protocol version is {PROTOCOL_VERSION}"),
        "sentinel protocol version",
    ));
    let _ = expect_close_frame(
        &mut ws_protocol,
        WS_CLOSE_PROTOCOL_INCOMPATIBLE,
        &info.token,
        home,
    );

    wait_for_ws_transport_close(&mut ws);
    wait_for_ws_transport_close(&mut ws_protocol);
    for request_id in &request_ids {
        assert!(
            ws_closed_log_present(home, request_id),
            "missing ws_closed log line for {request_id}"
        );
    }

    let logs_dir = home.join("logs");
    assert_log_files_sanitized(
        &logs_dir,
        &sentinels,
        &[
            "Authorization",
            "X-Api-Key",
            "X-Debug",
            "X-Forwarded-Authorization",
        ],
        "ws error envelope logs",
    );

    drop(guard);
}
