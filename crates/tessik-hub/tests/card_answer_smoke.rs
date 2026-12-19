//! Real-binary smoke test for answering Cards over authenticated HTTP.
//!
//! Spawns the compiled `tessik-hub` binary against an isolated temporary
//! `TESSIK_HOME`, seeds Cards through the store, and drives
//! `POST /api/commands` with `answer_card` over raw loopback TCP.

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
    Card, CardActionAuthoring, CardAnsweredPayload, CardAuthoring, CardEffect, CardEffectFailure,
    CardResolutionResult, CardStatus, CommandResponse, CommandResult, ErrorCode, ErrorEnvelope,
    EventPayload, EventsResponse,
};
use tessik_core::{CardAuthorScope, CardIds};
use tessik_store::Store;

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

const COMMAND_ID_A: &str = "0190d8f0-0000-7000-8000-00000000010a";
const COMMAND_ID_B: &str = "0190d8f0-0000-7000-8000-00000000010b";
const COMMAND_ID_C: &str = "0190d8f0-0000-7000-8000-00000000010c";
const COMMAND_ID_D: &str = "0190d8f0-0000-7000-8000-00000000010d";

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
    let authoring = CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: "Smoke card".to_string(),
        body: "Smoke card body".to_string(),
        actions,
    };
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

fn action(id: &str, label: &str, effect: Option<CardEffect>) -> CardActionAuthoring {
    CardActionAuthoring {
        id: id.to_string(),
        label: label.to_string(),
        default: Some(true),
        danger: None,
        declines: None,
        effect,
    }
}

fn answer_body(command_id: &str, card_id: &str, action_id: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "commandId": command_id,
        "command": {
            "type": "answer_card",
            "content": {
                "cardId": card_id,
                "actionId": action_id,
                "answers": [{"name": "q1", "value": "Yes"}],
            },
        },
    }))
    .expect("serialize answer command")
}

fn post_answer(info: &HubInfo, body: &[u8]) -> HttpResponse {
    http_request(
        info.port,
        "POST",
        "/api/commands",
        &json_headers(info),
        body,
    )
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

fn assert_card_answered_response(response: &HttpResponse, command_id: &str) -> CommandResponse {
    assert_eq!(
        response.status,
        200,
        "answer_card returned {}: {}",
        response.status,
        response.body_text()
    );
    response.assert_safe_headers();
    let decoded: CommandResponse =
        serde_json::from_slice(&response.body).expect("CommandResponse decode");
    assert_eq!(decoded.command_id, command_id);
    match &decoded.result {
        CommandResult::CardAnswered(answered) => {
            assert!(!answered.card_id.is_empty());
            assert!(!answered.resolution_id.is_empty());
        }
        other => panic!("expected card_answered result, got {other:?}"),
    }
    decoded
}

fn assert_card_read_answered(card: &Card) {
    assert_eq!(card.status, CardStatus::Answered);
    assert!(card.answered_at.is_some(), "answeredAt must be set");
}

#[test]
fn answer_effect_free_card_over_http_commits_replays_and_conflicts() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let card_id = entity(10);
    let revision_id = entity(11);
    {
        let store = sandbox.seed_store();
        seed_card(
            &store,
            CardAuthorScope::Mind,
            &card_id,
            &revision_id,
            vec![action("approve", "Approve", None)],
            1_700_000_000_000,
        );
        store.close_clean().expect("close seeded store");
    }
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let body = answer_body(COMMAND_ID_A, &card_id, "approve");
    let first = post_answer(&info, &body);
    let first_response = assert_card_answered_response(&first, COMMAND_ID_A);
    let CommandResult::CardAnswered(answered) = &first_response.result else {
        unreachable!();
    };
    assert_eq!(answered.card_id, card_id);

    let card = get_card(&info, &card_id);
    assert_card_read_answered(&card);
    let answered_at = card.answered_at.clone();

    let events = get_events(&info, &card_id);
    assert_eq!(
        events.events.len(),
        2,
        "card_created and card_answered only"
    );
    let answered_event = events
        .events
        .iter()
        .find(|event| event.event_type == "card_answered")
        .expect("card_answered event present");
    assert_eq!(
        answered_event.payload,
        tessik_contract::EventPayload::from_card_answered(&tessik_contract::CardAnsweredPayload {
            card_id: card_id.clone(),
            revision_id: revision_id.clone(),
            action_id: "approve".to_string(),
            resolution_id: answered.resolution_id.clone(),
            status: CardStatus::Answered,
        })
    );

    let replay = post_answer(&info, &body);
    let replay_response = assert_card_answered_response(&replay, COMMAND_ID_A);
    assert_eq!(replay_response, first_response);
    let events_after_replay = get_events(&info, &card_id);
    assert_eq!(
        events_after_replay, events,
        "replay must not append a duplicate event"
    );

    let payload_conflict_body = answer_body(COMMAND_ID_A, &card_id, "decline");
    let payload_conflict = post_answer(&info, &payload_conflict_body);
    assert_eq!(
        payload_conflict.status,
        409,
        "reused commandId with a different payload must conflict: {}",
        payload_conflict.body_text()
    );
    let payload_envelope: ErrorEnvelope =
        serde_json::from_slice(&payload_conflict.body).expect("error decode");
    assert_eq!(payload_envelope.error.code, ErrorCode::Conflict);
    assert_eq!(
        payload_envelope.error.message,
        "commandId already used with a different payload"
    );
    let card_after_payload_conflict = get_card(&info, &card_id);
    assert_eq!(card_after_payload_conflict.status, CardStatus::Answered);
    assert_eq!(card_after_payload_conflict.answered_at, answered_at);
    assert_eq!(
        get_events(&info, &card_id),
        events,
        "payload conflict must not append an event"
    );

    let conflict_body = answer_body(COMMAND_ID_B, &card_id, "approve");
    let conflict = post_answer(&info, &conflict_body);
    assert_eq!(
        conflict.status,
        409,
        "different commandId must conflict: {}",
        conflict.body_text()
    );
    let envelope: ErrorEnvelope = serde_json::from_slice(&conflict.body).expect("error decode");
    assert_eq!(envelope.error.code, ErrorCode::Conflict);
    assert_eq!(envelope.error.message, "card is not open");
    let card_after_conflict = get_card(&info, &card_id);
    assert_eq!(card_after_conflict.status, CardStatus::Answered);
    assert_eq!(card_after_conflict.answered_at, answered_at);
    assert_eq!(
        get_events(&info, &card_id),
        events,
        "conflict must not append an event"
    );

    shutdown_process(guard);
}

#[test]
fn answer_host_effect_card_over_http_records_typed_failure_and_replays() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let card_id = entity(20);
    let revision_id = entity(21);
    {
        let store = sandbox.seed_store();
        seed_card(
            &store,
            CardAuthorScope::Host,
            &card_id,
            &revision_id,
            vec![action("recover", "Recover", Some(CardEffect::RetryTurn))],
            1_700_000_000_000,
        );
        store.close_clean().expect("close seeded store");
    }
    let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

    let body = answer_body(COMMAND_ID_C, &card_id, "recover");
    let first = post_answer(&info, &body);
    let first_response = assert_card_answered_response(&first, COMMAND_ID_C);
    let CommandResult::CardAnswered(answered) = &first_response.result else {
        unreachable!();
    };

    let card = get_card(&info, &card_id);
    assert_card_read_answered(&card);
    let answered_at = card.answered_at.clone();

    let events = get_events(&info, &card_id);
    let answered_event = events
        .events
        .iter()
        .find(|event| event.event_type == "card_answered")
        .expect("card_answered event present");
    assert_eq!(
        answered_event.payload,
        EventPayload::from_card_answered(&CardAnsweredPayload {
            card_id: card_id.clone(),
            revision_id: revision_id.clone(),
            action_id: "recover".to_string(),
            resolution_id: answered.resolution_id.clone(),
            status: CardStatus::Answered,
        })
    );

    let replay = post_answer(&info, &body);
    let replay_response = assert_card_answered_response(&replay, COMMAND_ID_C);
    assert_eq!(replay_response, first_response);
    assert_eq!(
        get_events(&info, &card_id),
        events,
        "replay must not append a duplicate event"
    );

    let conflict_body = answer_body(COMMAND_ID_D, &card_id, "recover");
    let conflict = post_answer(&info, &conflict_body);
    assert_eq!(
        conflict.status,
        409,
        "different commandId must conflict: {}",
        conflict.body_text()
    );
    let envelope: ErrorEnvelope = serde_json::from_slice(&conflict.body).expect("error decode");
    assert_eq!(envelope.error.code, ErrorCode::Conflict);
    assert_eq!(envelope.error.message, "card is not open");
    let card_after_conflict = get_card(&info, &card_id);
    assert_eq!(card_after_conflict.status, CardStatus::Answered);
    assert_eq!(card_after_conflict.answered_at, answered_at);
    assert_eq!(get_events(&info, &card_id), events);

    shutdown_process(guard);
    let store = Store::open(&sandbox.home.join("hub.db")).expect("reopen store after stop");
    let resolution = store
        .card_resolution(&card_id)
        .expect("read resolution")
        .expect("resolution recorded");
    assert_eq!(
        resolution.result,
        CardResolutionResult::EffectFailed(CardEffectFailure {
            effect: CardEffect::RetryTurn,
            message: "host effect handler unavailable".to_string(),
        })
    );
    assert!(store.wakes_for_card(&card_id).expect("wakes").is_empty());
    store.close_clean().expect("close reopened store");
}
