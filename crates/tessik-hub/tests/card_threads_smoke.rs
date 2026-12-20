//! Real-binary smoke test for Card thread replies and read state over
//! authenticated HTTP.
//!
//! Spawns the compiled `tessik-hub` binary against an isolated temporary
//! `TESSIK_HOME`, seeds Cards through the store, and drives commands and
//! reads over raw loopback TCP.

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
    Card, CardActionAuthoring, CardAuthor, CardAuthoring, CardMessagesResponse, CardRead,
    CardReplied, CardRepliedWakePayload, CardStatus, CommandResponse, CommandResult, ErrorCode,
    ErrorEnvelope, EventsResponse, Snapshot, WakeKind, WakePayload, WakeRecipient, WakeStatus,
};
use tessik_core::{CardAuthorScope, CardIds, MAX_CARD_MESSAGES_LIMIT};
use tessik_store::Store;

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

const CMD_REPLY_1: &str = "0190d8f0-0000-7000-8000-000000000201";
const CMD_REPLY_2: &str = "0190d8f0-0000-7000-8000-000000000202";
const CMD_REPLY_3: &str = "0190d8f0-0000-7000-8000-000000000203";
const CMD_REPLY_4: &str = "0190d8f0-0000-7000-8000-000000000204";
const CMD_REPLY_5: &str = "0190d8f0-0000-7000-8000-000000000205";
const CMD_REPLY_6: &str = "0190d8f0-0000-7000-8000-000000000206";
const CMD_REPLY_7: &str = "0190d8f0-0000-7000-8000-000000000207";
const CMD_ANSWER: &str = "0190d8f0-0000-7000-8000-000000000208";
const CMD_WITHDRAW: &str = "0190d8f0-0000-7000-8000-000000000209";
const CMD_READ_1: &str = "0190d8f0-0000-7000-8000-00000000020a";
const CMD_READ_2: &str = "0190d8f0-0000-7000-8000-00000000020b";
const CMD_READ_3: &str = "0190d8f0-0000-7000-8000-00000000020c";
const CMD_MIND_WAKE: &str = "0190d8f0-0000-7000-8000-00000000020d";
const CMD_DRONE_WAKE: &str = "0190d8f0-0000-7000-8000-00000000020e";
const CMD_HOST_REPLY: &str = "0190d8f0-0000-7000-8000-00000000020f";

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

    fn stop(mut self, timeout: Duration) {
        if let Some(child) = self.child.as_mut() {
            let _ = wait_child(child, timeout);
            let _ = read_pipe(child.stderr.take());
            let _ = read_pipe(child.stdout.take());
        }
        self.child = None;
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
    let base_url = value
        .get("baseUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| "hub.json baseUrl is not a string".to_string())?;
    let token = value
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
    Ok(HubInfo { token, port })
}

fn wait_for_hub_info(child: &mut Child, home: &Path, previous: Option<&[u8]>) -> HubInfo {
    let path = home.join("hub.json");
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Ok(bytes) = fs::read(&path)
            && previous != Some(bytes.as_slice())
            && let Ok(info) = parse_hub_info(&bytes)
        {
            return info;
        }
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
            panic!("timed out waiting for hub.json");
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
fn shutdown_process(guard: HubGuard) {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    let pid = Pid::from_raw(guard.pid() as i32);
    kill(pid, Signal::SIGTERM).expect("send SIGTERM to hub process");
    guard.stop(EXIT_TIMEOUT);
}

#[cfg(not(unix))]
fn shutdown_process(mut guard: HubGuard) {
    if let Some(child) = guard.child.as_mut() {
        let _ = child.kill();
    }
    guard.stop(EXIT_TIMEOUT);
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

    fn assert_safe_headers(&self) {
        for (name, value) in &self.headers {
            let lower = name.to_ascii_lowercase();
            assert!(!lower.starts_with("access-control-"));
            assert_ne!(lower, "set-cookie");
            let _ = value;
        }
    }

    fn assert_no_secret(&self, token: &str) {
        assert!(!self.body_text().contains(token));
        for (name, value) in &self.headers {
            assert!(!name.contains(token));
            assert!(!value.contains(token));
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
        assert!(response_head.len() < 64 * 1024);
    }

    let head_text = String::from_utf8(response_head).expect("response headers utf8");
    let mut lines = head_text.split("\r\n");
    let status_line = lines.next().expect("status line");
    let mut parts = status_line.splitn(3, ' ');
    let _version = parts.next().unwrap_or("");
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

fn json_headers(info: &HubInfo) -> HeaderList {
    vec![
        host_header(info),
        auth_header(info),
        ("Content-Type".to_string(), "application/json".to_string()),
    ]
}

fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

fn seed_card(
    store: &Store,
    author: CardAuthorScope,
    card_id: &str,
    revision_id: &str,
    actions: Vec<CardActionAuthoring>,
    created_at_ms: i64,
) {
    seed_card_with_body(
        store,
        author,
        card_id,
        revision_id,
        actions,
        "Smoke card body",
        created_at_ms,
    );
}

fn seed_card_with_body(
    store: &Store,
    author: CardAuthorScope,
    card_id: &str,
    revision_id: &str,
    actions: Vec<CardActionAuthoring>,
    body: &str,
    created_at_ms: i64,
) {
    let authoring = CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "Smoke card".to_string(),
        body: body.to_string(),
        actions,
        evidence: None,
    };
    seed_card_authoring(
        store,
        author,
        authoring,
        card_id,
        revision_id,
        created_at_ms,
    );
}

fn seed_card_authoring(
    store: &Store,
    author: CardAuthorScope,
    authoring: CardAuthoring,
    card_id: &str,
    revision_id: &str,
    created_at_ms: i64,
) {
    store
        .emit_card(
            &author,
            &authoring,
            CardIds {
                card_id: card_id.to_string(),
                revision_id: revision_id.to_string(),
            },
            created_at_ms,
        )
        .expect("emit card for smoke test");
}

fn action(id: &str, label: &str) -> CardActionAuthoring {
    CardActionAuthoring {
        id: id.to_string(),
        label: label.to_string(),
        default: Some(true),
        danger: None,
        declines: None,
        effect: None,
    }
}

fn reply_body(command_id: &str, card_id: &str, body: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "commandId": command_id,
        "command": {
            "type": "reply_to_card",
            "content": {
                "cardId": card_id,
                "body": body,
            },
        },
    }))
    .expect("serialize reply command")
}

fn mark_read_body(command_id: &str, card_id: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "commandId": command_id,
        "command": {
            "type": "mark_card_read",
            "content": {
                "cardId": card_id,
            },
        },
    }))
    .expect("serialize mark read command")
}

fn answer_body(command_id: &str, card_id: &str, action_id: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "commandId": command_id,
        "command": {
            "type": "answer_card",
            "content": {
                "cardId": card_id,
                "actionId": action_id,
            },
        },
    }))
    .expect("serialize answer command")
}

fn withdraw_body(command_id: &str, card_id: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "commandId": command_id,
        "command": {
            "type": "withdraw_card",
            "content": {
                "cardId": card_id,
            },
        },
    }))
    .expect("serialize withdraw command")
}

fn post_command(info: &HubInfo, body: &[u8]) -> HttpResponse {
    http_request(
        info.port,
        "POST",
        "/api/commands",
        &json_headers(info),
        body,
    )
}

fn decode_command_response(response: &HttpResponse, command_id: &str) -> CommandResponse {
    assert_eq!(
        response.status,
        200,
        "command returned {}: {}",
        response.status,
        response.body_text()
    );
    response.assert_safe_headers();
    let decoded: CommandResponse =
        serde_json::from_slice(&response.body).expect("CommandResponse decode");
    assert_eq!(decoded.command_id, command_id);
    decoded
}

fn assert_error_response(
    response: &HttpResponse,
    status: u16,
    code: ErrorCode,
    message: &str,
    token: &str,
) {
    assert_eq!(
        response.status,
        status,
        "expected status {status}, body: {}",
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(token);
    let envelope: ErrorEnvelope =
        serde_json::from_slice(&response.body).expect("ErrorEnvelope decode");
    assert_eq!(
        envelope.error.code,
        code,
        "unexpected error envelope: {}",
        response.body_text()
    );
    assert_eq!(
        envelope.error.message,
        message,
        "unexpected error envelope: {}",
        response.body_text()
    );
    assert!(!envelope.error.retryable);
    assert!(
        envelope
            .error
            .request_id
            .as_deref()
            .is_some_and(|id| !id.is_empty()),
        "requestId must be present: {}",
        response.body_text()
    );
}

fn get_card(info: &HubInfo, card_id: &str) -> Card {
    let path = format!("/api/cards/{card_id}");
    let response = http_request(info.port, "GET", &path, &base_headers(info), &[]);
    assert_eq!(
        response.status,
        200,
        "GET {path} returned {}: {}",
        response.status,
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    serde_json::from_slice(&response.body).expect("Card decode")
}

fn get_snapshot(info: &HubInfo) -> Snapshot {
    let response = http_request(info.port, "GET", "/api/snapshot", &base_headers(info), &[]);
    assert_eq!(
        response.status,
        200,
        "GET /api/snapshot returned {}: {}",
        response.status,
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    serde_json::from_slice(&response.body).expect("Snapshot decode")
}

fn get_events(info: &HubInfo, card_id: &str) -> EventsResponse {
    let path = format!("/api/events?cardId={card_id}");
    let response = http_request(info.port, "GET", &path, &base_headers(info), &[]);
    assert_eq!(
        response.status,
        200,
        "GET {path} returned {}: {}",
        response.status,
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    serde_json::from_slice(&response.body).expect("EventsResponse decode")
}

fn get_messages_response(info: &HubInfo, card_id: &str, query: Option<&str>) -> HttpResponse {
    let path = match query {
        None => format!("/api/cards/{card_id}/messages"),
        Some(query) => format!("/api/cards/{card_id}/messages?{query}"),
    };
    http_request(info.port, "GET", &path, &base_headers(info), &[])
}

fn get_messages(info: &HubInfo, card_id: &str, query: Option<&str>) -> CardMessagesResponse {
    let response = get_messages_response(info, card_id, query);
    assert_eq!(
        response.status,
        200,
        "GET messages {query:?} returned {}: {}",
        response.status,
        response.body_text()
    );
    response.assert_safe_headers();
    response.assert_no_secret(&info.token);
    serde_json::from_slice(&response.body).expect("CardMessagesResponse decode")
}

fn assert_replied_response(
    response: &HttpResponse,
    command_id: &str,
    card_id: &str,
) -> (CommandResponse, String) {
    let decoded = decode_command_response(response, command_id);
    let message_id = match &decoded.result {
        CommandResult::CardReplied(CardReplied {
            card_id: replied_card,
            message_id,
        }) => {
            assert_eq!(replied_card, card_id);
            assert!(!message_id.is_empty());
            message_id.clone()
        }
        other => panic!("expected card_replied result, got {other:?}"),
    };
    (decoded, message_id)
}

fn assert_reply_event_compact(events: &EventsResponse, reply_body_text: &str) {
    let replied: Vec<_> = events
        .events
        .iter()
        .filter(|event| event.event_type == "card_replied")
        .collect();
    assert!(!replied.is_empty(), "card_replied event present");
    for event in replied {
        let keys: Vec<&str> = event.payload.fields.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["cardId", "messageId", "status"]);
        let payload_json = serde_json::to_string(&event.payload).expect("serialize payload");
        let event_json = serde_json::to_string(event).expect("serialize event");
        assert!(!payload_json.contains(reply_body_text));
        assert!(!event_json.contains(reply_body_text));
        assert!(!payload_json.contains("\"body\""));
    }
}

#[test]
fn reply_to_open_and_closed_cards_threads_idempotently_and_paginates() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let mind_card_id = entity(700);
    let mind_revision_id = entity(701);
    let host_card_id = entity(710);
    let host_revision_id = entity(711);
    let mind_body = "Smoke card body";
    let host_body = "Host card body SECRET-BODY-MARKER";
    {
        let store = sandbox.seed_store();
        seed_card_with_body(
            &store,
            CardAuthorScope::Mind,
            &mind_card_id,
            &mind_revision_id,
            vec![action("approve", "Approve")],
            mind_body,
            1_700_000_000_000,
        );
        seed_card_with_body(
            &store,
            CardAuthorScope::Host,
            &host_card_id,
            &host_revision_id,
            Vec::new(),
            host_body,
            1_700_000_001_000,
        );
        store.close_clean().expect("close seeded store");
    }
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    // Reply on an open Card; card status and read state stay unchanged.
    let reply_one_body = "first reply THREAD-SECRET";
    let first = post_command(
        &info,
        &reply_body(CMD_REPLY_1, &mind_card_id, reply_one_body),
    );
    let (first_response, message_one) = assert_replied_response(&first, CMD_REPLY_1, &mind_card_id);
    let card = get_card(&info, &mind_card_id);
    assert_eq!(card.status, CardStatus::Open);
    assert!(card.read_at.is_none());

    let events_after_first = get_events(&info, &mind_card_id);
    assert_reply_event_compact(&events_after_first, reply_one_body);
    let events_json = serde_json::to_string(&events_after_first).expect("serialize events");
    assert!(!events_json.contains(mind_body));
    assert!(!events_json.contains(reply_one_body));
    let first_messages = get_messages(&info, &mind_card_id, None);
    assert_eq!(first_messages.messages.len(), 1);
    assert_eq!(first_messages.messages[0].id, message_one);
    assert_eq!(first_messages.messages[0].card_id, mind_card_id);
    assert_eq!(first_messages.messages[0].author, CardAuthor::Host);
    assert_eq!(first_messages.messages[0].body, reply_one_body);
    assert!(!first_messages.has_more);

    // Replaying the command returns the stored result without duplicates.
    let replay = post_command(
        &info,
        &reply_body(CMD_REPLY_1, &mind_card_id, reply_one_body),
    );
    let (replay_response, replay_message_id) =
        assert_replied_response(&replay, CMD_REPLY_1, &mind_card_id);
    assert_eq!(replay_response, first_response);
    assert_eq!(replay_message_id, message_one);
    assert_eq!(
        get_messages(&info, &mind_card_id, None).messages.len(),
        1,
        "replay must not add a duplicate message"
    );
    assert_eq!(
        get_events(&info, &mind_card_id),
        events_after_first,
        "replay must not append a duplicate event"
    );

    // Same command id with a different payload conflicts.
    let payload_conflict = post_command(
        &info,
        &reply_body(CMD_REPLY_1, &mind_card_id, "different reply"),
    );
    assert_error_response(
        &payload_conflict,
        409,
        ErrorCode::Conflict,
        "commandId already used with a different payload",
        &info.token,
    );

    // Reply after the Card is answered: allowed, status remains answered.
    let answered = post_command(&info, &answer_body(CMD_ANSWER, &mind_card_id, "approve"));
    let _ = decode_command_response(&answered, CMD_ANSWER);
    assert_eq!(get_card(&info, &mind_card_id).status, CardStatus::Answered);
    let closed_reply = post_command(
        &info,
        &reply_body(CMD_REPLY_2, &mind_card_id, "reply after answer"),
    );
    let (_closed_response, message_two) =
        assert_replied_response(&closed_reply, CMD_REPLY_2, &mind_card_id);
    assert_eq!(get_card(&info, &mind_card_id).status, CardStatus::Answered);

    let mind_messages = get_messages(&info, &mind_card_id, None);
    assert!(!mind_messages.has_more);
    assert_eq!(mind_messages.messages.len(), 2);
    assert_eq!(mind_messages.messages[0].id, message_one);
    assert_eq!(mind_messages.messages[1].id, message_two);
    assert_eq!(mind_messages.messages[1].body, "reply after answer");

    // Reply after the Card is withdrawn: allowed, status remains withdrawn.
    let withdrawn = post_command(&info, &withdraw_body(CMD_WITHDRAW, &host_card_id));
    let _ = decode_command_response(&withdrawn, CMD_WITHDRAW);
    assert_eq!(get_card(&info, &host_card_id).status, CardStatus::Withdrawn);
    let withdraw_reply = post_command(
        &info,
        &reply_body(CMD_REPLY_3, &host_card_id, "reply after withdraw"),
    );
    let (_withdraw_response, _withdraw_message) =
        assert_replied_response(&withdraw_reply, CMD_REPLY_3, &host_card_id);
    assert_eq!(get_card(&info, &host_card_id).status, CardStatus::Withdrawn);
    assert_eq!(get_messages(&info, &host_card_id, None).messages.len(), 1);

    // Pagination over five messages on the withdrawn Host Card.
    let mut host_messages = vec![
        get_messages(&info, &host_card_id, None).messages[0]
            .id
            .clone(),
    ];
    for (command_id, body) in [
        (CMD_REPLY_4, "page body 2"),
        (CMD_REPLY_5, "page body 3"),
        (CMD_REPLY_6, "page body 4"),
        (CMD_REPLY_7, "page body 5"),
    ] {
        let response = post_command(&info, &reply_body(command_id, &host_card_id, body));
        let (_response, message_id) = assert_replied_response(&response, command_id, &host_card_id);
        host_messages.push(message_id);
    }
    assert_eq!(host_messages.len(), 5);

    let all_messages = get_messages(&info, &host_card_id, None);
    assert_eq!(all_messages.messages.len(), 5);
    assert!(!all_messages.has_more);
    assert_eq!(
        all_messages
            .messages
            .iter()
            .map(|message| message.id.clone())
            .collect::<Vec<_>>(),
        host_messages
    );

    let page_one = get_messages(&info, &host_card_id, Some("limit=2"));
    assert_eq!(page_one.messages.len(), 2);
    assert_eq!(page_one.messages[0].id, host_messages[0]);
    assert_eq!(page_one.messages[1].id, host_messages[1]);
    assert!(page_one.has_more);

    let after_query = format!("after={}&limit=2", host_messages[1]);
    let page_two = get_messages(&info, &host_card_id, Some(&after_query));
    assert_eq!(page_two.messages.len(), 2);
    assert_eq!(page_two.messages[0].id, host_messages[2]);
    assert_eq!(page_two.messages[1].id, host_messages[3]);
    assert!(page_two.has_more);

    let last_query = format!("after={}&limit=2", host_messages[3]);
    let page_three = get_messages(&info, &host_card_id, Some(&last_query));
    assert_eq!(page_three.messages.len(), 1);
    assert_eq!(page_three.messages[0].id, host_messages[4]);
    assert!(!page_three.has_more);

    let before_query = format!("before={}&limit=2", host_messages[3]);
    let before_page = get_messages(&info, &host_card_id, Some(&before_query));
    assert_eq!(before_page.messages.len(), 2);
    assert_eq!(before_page.messages[0].id, host_messages[0]);
    assert_eq!(before_page.messages[1].id, host_messages[1]);
    assert!(before_page.has_more);

    let before_first_query = format!("before={}", host_messages[1]);
    let before_first = get_messages(&info, &host_card_id, Some(&before_first_query));
    assert_eq!(before_first.messages.len(), 1);
    assert_eq!(before_first.messages[0].id, host_messages[0]);
    assert!(!before_first.has_more);

    let bounded_query = format!(
        "after={}&before={}&limit=10",
        host_messages[0], host_messages[3]
    );
    let bounded = get_messages(&info, &host_card_id, Some(&bounded_query));
    assert_eq!(bounded.messages.len(), 2);
    assert_eq!(bounded.messages[0].id, host_messages[1]);
    assert_eq!(bounded.messages[1].id, host_messages[2]);
    assert!(!bounded.has_more);

    // Host Card events never carry the body or evidence text.
    let host_events = get_events(&info, &host_card_id);
    let host_events_json = serde_json::to_string(&host_events).expect("serialize events");
    assert!(!host_events_json.contains(host_body));
    assert!(!host_events_json.contains("reply after withdraw"));
    assert!(!host_events_json.contains("page body"));

    shutdown_process(guard);
}

#[test]
fn card_messages_route_enforces_auth_methods_queries_and_not_found() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let card_id = entity(800);
    let revision_id = entity(801);
    {
        let store = sandbox.seed_store();
        seed_card(
            &store,
            CardAuthorScope::Host,
            &card_id,
            &revision_id,
            Vec::new(),
            1_700_000_000_000,
        );
        store.close_clean().expect("close seeded store");
    }
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let path = format!("/api/cards/{card_id}/messages");
    let missing_auth = http_request(info.port, "GET", &path, &[host_header(&info)], &[]);
    assert_error_response(
        &missing_auth,
        401,
        ErrorCode::Unauthorized,
        "unauthorized",
        &info.token,
    );
    let wrong_auth = http_request(
        info.port,
        "GET",
        &path,
        &[
            host_header(&info),
            (
                "Authorization".to_string(),
                "Bearer wrong-token".to_string(),
            ),
        ],
        &[],
    );
    assert_error_response(
        &wrong_auth,
        401,
        ErrorCode::Unauthorized,
        "unauthorized",
        &info.token,
    );

    let wrong_host = http_request(
        info.port,
        "GET",
        &path,
        &[
            ("Host".to_string(), format!("localhost:{}", info.port)),
            auth_header(&info),
        ],
        &[],
    );
    assert_error_response(
        &wrong_host,
        403,
        ErrorCode::Forbidden,
        "invalid host",
        &info.token,
    );

    let bad_origin = http_request(
        info.port,
        "GET",
        &path,
        &[
            host_header(&info),
            auth_header(&info),
            ("Origin".to_string(), "http://evil.example".to_string()),
        ],
        &[],
    );
    assert_error_response(
        &bad_origin,
        403,
        ErrorCode::Forbidden,
        "invalid origin",
        &info.token,
    );
    for origin in ["tauri://localhost", "http://tauri.localhost"] {
        let accepted = http_request(
            info.port,
            "GET",
            &path,
            &[
                host_header(&info),
                auth_header(&info),
                ("Origin".to_string(), origin.to_string()),
            ],
            &[],
        );
        assert_eq!(accepted.status, 200, "allowed origin {origin} accepted");
    }

    let incompatible = http_request(
        info.port,
        "GET",
        &path,
        &[
            host_header(&info),
            auth_header(&info),
            ("X-Tessik-Protocol-Version".to_string(), "2.0.0".to_string()),
        ],
        &[],
    );
    assert_eq!(incompatible.status, 426);
    let incompatible_envelope: ErrorEnvelope =
        serde_json::from_slice(&incompatible.body).expect("error decode");
    assert_eq!(
        incompatible_envelope.error.code,
        ErrorCode::ProtocolIncompatible
    );

    let compatible = http_request(
        info.port,
        "GET",
        &path,
        &[
            host_header(&info),
            auth_header(&info),
            ("X-Tessik-Protocol-Version".to_string(), "1.9.9".to_string()),
        ],
        &[],
    );
    assert_eq!(compatible.status, 200);

    for method in ["POST", "PUT", "PATCH", "DELETE"] {
        let response = http_request(info.port, method, &path, &json_headers(&info), b"{}");
        assert_error_response(
            &response,
            400,
            ErrorCode::InvalidCommand,
            "method not allowed",
            &info.token,
        );
    }

    let no_content_type = http_request(
        info.port,
        "POST",
        "/api/commands",
        &base_headers(&info),
        &reply_body(CMD_REPLY_1, &card_id, "no content type"),
    );
    assert_error_response(
        &no_content_type,
        400,
        ErrorCode::InvalidCommand,
        "content-type must be application/json",
        &info.token,
    );

    let over_limit = format!("limit={}", MAX_CARD_MESSAGES_LIMIT + 1);
    let bad_queries = [
        ("foo=1", "invalid query"),
        ("after", "invalid query"),
        ("after=", "invalid query"),
        ("before=", "invalid query"),
        ("after=a&after=b", "invalid query"),
        ("before=a&before=b", "invalid query"),
        ("limit=2&limit=3", "invalid query"),
        ("after=%zz", "invalid query"),
        ("before=%", "invalid query"),
        ("limit=0", "invalid limit"),
        ("limit=abc", "invalid limit"),
        ("limit=-1", "invalid limit"),
        ("limit=", "invalid limit"),
        (over_limit.as_str(), "invalid limit"),
    ];
    for (query, message) in bad_queries {
        let response = get_messages_response(&info, &card_id, Some(query));
        assert_error_response(
            &response,
            400,
            ErrorCode::InvalidCommand,
            message,
            &info.token,
        );
    }

    let max_limit = format!("limit={MAX_CARD_MESSAGES_LIMIT}");
    let max_response = get_messages_response(&info, &card_id, Some(&max_limit));
    assert_eq!(max_response.status, 200);

    let unknown_cursor = format!("after={}", entity(999));
    let unknown_cursor_response = get_messages_response(&info, &card_id, Some(&unknown_cursor));
    assert_eq!(
        unknown_cursor_response.status,
        400,
        "unknown cursor must be invalid input: {}",
        unknown_cursor_response.body_text()
    );
    let cursor_envelope: ErrorEnvelope =
        serde_json::from_slice(&unknown_cursor_response.body).expect("error decode");
    assert_eq!(cursor_envelope.error.code, ErrorCode::InvalidCommand);

    let missing_card_path = format!("/api/cards/{}/messages", entity(999));
    let missing_card = http_request(
        info.port,
        "GET",
        &missing_card_path,
        &base_headers(&info),
        &[],
    );
    assert_error_response(
        &missing_card,
        404,
        ErrorCode::NotFound,
        "not found",
        &info.token,
    );

    for invalid_path in [
        format!("/api/cards/{card_id}/messages/extra"),
        format!("/api/cards/{card_id}/messages/"),
        format!("/api/cards/{card_id}/messages%zz"),
    ] {
        let response = http_request(info.port, "GET", &invalid_path, &base_headers(&info), &[]);
        assert_error_response(
            &response,
            404,
            ErrorCode::NotFound,
            "not found",
            &info.token,
        );
    }

    shutdown_process(guard);
}

#[test]
fn mark_card_read_sets_read_at_once_reflects_snapshot_and_stays_quiet() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let card_id = entity(900);
    let revision_id = entity(901);
    let second_card_id = entity(910);
    {
        let store = sandbox.seed_store();
        seed_card(
            &store,
            CardAuthorScope::Host,
            &card_id,
            &revision_id,
            Vec::new(),
            1_700_000_000_000,
        );
        seed_card(
            &store,
            CardAuthorScope::Host,
            &second_card_id,
            &entity(911),
            Vec::new(),
            1_700_000_001_000,
        );
        store.close_clean().expect("close seeded store");
    }
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let initial_card = get_card(&info, &card_id);
    assert!(initial_card.read_at.is_none(), "unread starts null");
    let initial_snapshot = get_snapshot(&info);
    assert!(
        initial_snapshot
            .cards
            .iter()
            .find(|card| card.id == card_id)
            .expect("card in snapshot")
            .read_at
            .is_none()
    );

    let first = post_command(&info, &mark_read_body(CMD_READ_1, &card_id));
    let first_response = decode_command_response(&first, CMD_READ_1);
    assert_eq!(
        first_response.result,
        CommandResult::CardRead(CardRead {
            card_id: card_id.clone(),
        })
    );

    let read_card = get_card(&info, &card_id);
    let read_at = read_card.read_at.clone().expect("readAt set");
    assert_eq!(read_card.status, CardStatus::Open);
    let snapshot = get_snapshot(&info);
    assert_eq!(
        snapshot
            .cards
            .iter()
            .find(|card| card.id == card_id)
            .expect("card in snapshot")
            .read_at,
        Some(read_at.clone())
    );

    let events = get_events(&info, &card_id);
    assert_eq!(events.events.len(), 2, "card_created and card_read only");
    let read_event = events
        .events
        .iter()
        .find(|event| event.event_type == "card_read")
        .expect("card_read event present");
    let keys: Vec<&str> = read_event
        .payload
        .fields
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, vec!["cardId", "status"]);
    assert_eq!(
        read_event.payload.fields.get("cardId"),
        Some(&json!(card_id))
    );
    assert_eq!(
        read_event.payload.fields.get("status"),
        Some(&json!("open"))
    );
    let event_json = serde_json::to_string(&events).expect("serialize events");
    assert!(!event_json.contains("\"body\""));
    assert!(!event_json.contains("Smoke card body"));

    let replay = post_command(&info, &mark_read_body(CMD_READ_1, &card_id));
    let replay_response = decode_command_response(&replay, CMD_READ_1);
    assert_eq!(replay_response, first_response);
    assert_eq!(
        get_events(&info, &card_id),
        events,
        "replay must not append a duplicate event"
    );
    assert_eq!(get_card(&info, &card_id).read_at, Some(read_at.clone()));

    let second = post_command(&info, &mark_read_body(CMD_READ_2, &card_id));
    let second_response = decode_command_response(&second, CMD_READ_2);
    assert_eq!(
        second_response.result,
        CommandResult::CardRead(CardRead {
            card_id: card_id.clone(),
        })
    );
    assert_eq!(
        get_events(&info, &card_id),
        events,
        "second mark read must not append an event"
    );
    assert_eq!(get_card(&info, &card_id).read_at, Some(read_at));

    let payload_conflict = post_command(&info, &mark_read_body(CMD_READ_1, &second_card_id));
    assert_error_response(
        &payload_conflict,
        409,
        ErrorCode::Conflict,
        "commandId already used with a different payload",
        &info.token,
    );
    assert!(get_card(&info, &second_card_id).read_at.is_none());
    assert_eq!(
        get_events(&info, &second_card_id).events.len(),
        1,
        "conflict must not write to the other card"
    );

    let missing = post_command(&info, &mark_read_body(CMD_READ_3, &entity(999)));
    assert_error_response(&missing, 404, ErrorCode::NotFound, "not found", &info.token);

    shutdown_process(guard);
}

#[test]
fn reply_to_agent_authored_cards_queues_wakes_and_host_cards_do_not() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let mind_card_id = entity(1000);
    let drone_task_id = entity(1001);
    let drone_id = entity(1002);
    let drone_card_id = entity(1003);
    let host_card_id = entity(1004);
    {
        let store = sandbox.seed_store();
        seed_card(
            &store,
            CardAuthorScope::Mind,
            &mind_card_id,
            &entity(1010),
            Vec::new(),
            1_700_000_000_000,
        );
        seed_card_authoring(
            &store,
            CardAuthorScope::Drone {
                task_id: drone_task_id.clone(),
                drone_id: drone_id.clone(),
            },
            CardAuthoring {
                project_id: Some(entity(1005)),
                task_id: Some(drone_task_id),
                drone_id: Some(drone_id),
                session_id: None,
                title: "Drone card".to_string(),
                body: "Drone card body".to_string(),
                actions: Vec::new(),
                evidence: None,
            },
            &drone_card_id,
            &entity(1011),
            1_700_000_000_500,
        );
        seed_card(
            &store,
            CardAuthorScope::Host,
            &host_card_id,
            &entity(1012),
            Vec::new(),
            1_700_000_001_000,
        );
        store.close_clean().expect("close seeded store");
    }
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let mind_reply = post_command(
        &info,
        &reply_body(CMD_MIND_WAKE, &mind_card_id, "reply to mind"),
    );
    let (_mind_response, mind_message_id) =
        assert_replied_response(&mind_reply, CMD_MIND_WAKE, &mind_card_id);
    let drone_reply = post_command(
        &info,
        &reply_body(CMD_DRONE_WAKE, &drone_card_id, "reply to drone"),
    );
    let (_drone_response, drone_message_id) =
        assert_replied_response(&drone_reply, CMD_DRONE_WAKE, &drone_card_id);
    let host_reply = post_command(
        &info,
        &reply_body(CMD_HOST_REPLY, &host_card_id, "reply to host"),
    );
    let _ = assert_replied_response(&host_reply, CMD_HOST_REPLY, &host_card_id);

    shutdown_process(guard);

    let store = Store::open(&sandbox.home.join("hub.db")).expect("reopen store");
    let mind_wakes = store.wakes_for_card(&mind_card_id).expect("mind wakes");
    assert_eq!(mind_wakes.len(), 1);
    assert_eq!(mind_wakes[0].recipient, WakeRecipient::Mind);
    assert_eq!(mind_wakes[0].kind, WakeKind::CardReplied);
    assert_eq!(mind_wakes[0].status, WakeStatus::Pending);
    assert_eq!(
        mind_wakes[0].payload,
        WakePayload::CardReplied(CardRepliedWakePayload {
            card_id: mind_card_id.clone(),
            message_id: mind_message_id,
            author: CardAuthor::Host,
        })
    );
    assert_eq!(
        mind_wakes[0].refs.card_id.as_deref(),
        Some(mind_card_id.as_str())
    );

    let drone_wakes = store.wakes_for_card(&drone_card_id).expect("drone wakes");
    assert_eq!(drone_wakes.len(), 1);
    assert_eq!(drone_wakes[0].recipient, WakeRecipient::Drone);
    assert_eq!(drone_wakes[0].kind, WakeKind::CardReplied);
    assert_eq!(
        drone_wakes[0].payload,
        WakePayload::CardReplied(CardRepliedWakePayload {
            card_id: drone_card_id.clone(),
            message_id: drone_message_id,
            author: CardAuthor::Host,
        })
    );

    assert!(
        store
            .wakes_for_card(&host_card_id)
            .expect("host wakes")
            .is_empty(),
        "Host-authored cards get no wake"
    );
    store.close_clean().expect("close reopened store");
}
