//! Integration tests for Hub turn cut-off wiring, pause projection,
//! pre-request key checks, and automatic retry/context-overflow coordination
//! (ADR 0005, TES-80, TES-81).

use std::collections::VecDeque;
use std::future::Future;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use tessik_contract::{
    ACTIVITY_VISIBLE_EVENT_TYPES, CutoffKind, EVENT_TURN_CUTOFF_DISMISSED,
    EVENT_TURN_CUTOFF_OPENED, EVENT_TURN_CUTOFF_RESOLVED, ModelRole, Provider,
    ProviderVerification, SessionKind, TurnCutoffStatus,
};
use tessik_core::keychain::{Keychain, KeychainError};
use tessik_core::{
    MemoryKeychain, NETWORK_TRANSIENT_RETRY_DELAY_MS, OMP_ERROR_CONTEXT_OVERFLOW,
    OMP_ERROR_TRANSIENT, OpenSessionRecord, ProviderKeyState, RecoveryPath, Secret,
    SessionRowStatus,
};
use tessik_hub::artifacts::ArtifactStore;
use tessik_hub::cutoffs::{
    FailedTurnCutoffInput, PRE_REQUEST_STOP_REASON, PreRequestCutoffInput, TurnCutoffError,
    TurnCutoffRecovery, TurnCutoffService, TurnRetryClock, TurnRetryControl, TurnRetryControlError,
};
use tessik_hub::effects::UnavailableHostEffectHandler;
use tessik_hub::logging::HubLogger;
use tessik_hub::publisher::EventPublisher;
use tessik_hub::runtime::{RuntimeState, RuntimeUnavailable, RuntimeUnavailableReason};
use tessik_hub::server::{self, ServeParams};
use tessik_hub::session_roles::SessionRoleRegistry;
use tessik_store::{EventsQuery, OpenTurnCutoffInput, Store, StoreError};
use tokio::sync::watch;

const TOKEN: &str = "turn-cutoff-loopback-token";

fn hash(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

fn open_session(store: &Store, id: &str, dir: &str, kind: SessionKind, created_at_ms: i64) {
    store
        .open_session(OpenSessionRecord {
            id: id.to_string(),
            kind,
            drone_id: (kind == SessionKind::Drone).then(|| entity(900)),
            session_dir: dir.to_string(),
            native_session_file: format!("native-{dir}.jsonl"),
            stamp: hash('a'),
            prompt_hash: hash('b'),
            tools_hash: hash('c'),
            cwd: "/work".to_string(),
            created_at_ms,
        })
        .expect("open session");
}

struct TestServer {
    port: u16,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl TestServer {
    async fn stop(mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
            let _ = handle.await;
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

async fn start_hub(home: &Path, store: Store) -> TestServer {
    let logger = Arc::new(HubLogger::open(home).expect("open test logger"));
    let artifacts = ArtifactStore::new(home.to_path_buf(), store.clone());
    let (listener, port) = server::bind_loopback(0).await.expect("bind loopback");
    let params = ServeParams {
        port,
        hub_name: "Tessik".to_string(),
        token: TOKEN.to_string(),
        dev_origin: None,
        store,
        artifacts,
        logger,
        effect_handler: Arc::new(UnavailableHostEffectHandler),
        runtime: RuntimeState::Unavailable(RuntimeUnavailable {
            reason: RuntimeUnavailableReason::HubExecutableUnavailable,
        }),
        keychain: Arc::new(tessik_core::MemoryKeychain::new()),
        provider_keys: Arc::new(tessik_hub::provider_keys::HttpsVerificationTransport::new()),
        session_roles: Arc::new(SessionRoleRegistry::new()),
    };
    let handle = tokio::spawn(async move {
        if let Err(error) = server::serve(listener, params, std::future::pending::<()>()).await {
            panic!("test hub serve failed: {error}");
        }
    });
    TestServer {
        port,
        handle: Some(handle),
    }
}

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

fn http_request(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect hub");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .expect("write timeout");
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    if let Some(token) = token {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if let Some(body) = body {
        request.push_str("Content-Type: application/json\r\n");
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .expect("write request headers");
    if let Some(body) = body {
        stream
            .write_all(body.as_bytes())
            .expect("write request body");
    }
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response header terminator");
    let headers = std::str::from_utf8(&raw[..split]).expect("utf8 headers");
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("status code");
    let mut body = raw[split + 4..].to_vec();
    if let Some(length) = headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())
            .flatten()
    }) {
        body.truncate(length);
    }
    HttpResponse { status, body }
}

fn get_json(port: u16, path: &str) -> Value {
    let response = http_request(port, "GET", path, Some(TOKEN), None);
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    serde_json::from_slice(&response.body).expect("response JSON")
}

fn test_home() -> (TempDir, PathBuf, Store) {
    let directory = TempDir::new().expect("tempdir");
    let home = directory.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    (directory, home, store)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snapshot_projects_session_pause_and_open_cutoff_without_mutating_status() {
    let (_directory, home, store) = test_home();
    let session_a = entity(1);
    let session_b = entity(2);
    open_session(
        &store,
        &session_a,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_b,
        "session-b",
        SessionKind::Drone,
        1_700_000_000_100,
    );

    let transcript_dir = home.join("sessions").join("session-a");
    std::fs::create_dir_all(&transcript_dir).expect("transcript dir");
    let transcript_path = transcript_dir.join("transcript.jsonl");
    let transcript = b"{\"type\":\"user_message\",\"content\":{\"text\":\"keep me\"}}\n";
    std::fs::write(&transcript_path, transcript).expect("write transcript");

    let cutoff = store
        .open_turn_cutoff(OpenTurnCutoffInput {
            session_id: session_a.clone(),
            project_id: Some(entity(101)),
            task_id: Some(entity(102)),
            drone_id: Some(entity(103)),
            kind: tessik_contract::CutoffKind::RateLimited,
            stop_reason: "error".to_string(),
            error_status: Some(429),
            error_id: Some(tessik_core::OMP_ERROR_USAGE_LIMIT),
            retryable: Some(true),
            failed_message_id: Some("msg-user-failed".to_string()),
            card_id: Some(entity(104)),
            created_at_ms: 1_700_000_000_000,
        })
        .expect("open cutoff");

    let server = start_hub(&home, store.clone()).await;
    let snapshot = get_json(server.port, "/api/snapshot");
    assert_eq!(
        snapshot["sessions"],
        json!([
            {
                "id": session_a,
                "kind": "mind",
                "paused": true,
                "openCutoff": {
                    "id": cutoff.cutoff.id,
                    "sessionId": session_a,
                    "projectId": entity(101),
                    "taskId": entity(102),
                    "droneId": entity(103),
                    "kind": "rate_limited",
                    "stopReason": "error",
                    "errorStatus": 429,
                    "errorId": 524288,
                    "retryable": true,
                    "failedMessageId": "msg-user-failed",
                    "cardId": entity(104),
                    "status": "open",
                    "createdAt": "2023-11-14T22:13:20.000Z",
                    "resolvedAt": null,
                },
            },
            {
                "id": session_b,
                "kind": "drone",
                "paused": false,
                "openCutoff": null,
            }
        ])
    );

    assert_eq!(
        store
            .get_session(&session_a)
            .expect("session a")
            .expect("row")
            .status,
        SessionRowStatus::Open
    );
    assert_eq!(
        store
            .get_session(&session_b)
            .expect("session b")
            .expect("row")
            .status,
        SessionRowStatus::Open
    );
    assert_eq!(
        std::fs::read(&transcript_path).expect("read transcript"),
        transcript
    );

    let events = get_json(server.port, &format!("/api/events?sessionId={session_a}"));
    let events = events["events"].as_array().expect("events array");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["type"], json!("turn_cutoff_opened"));
    assert_eq!(events[0]["payload"]["cutoffId"], json!(cutoff.cutoff.id));
    assert_eq!(events[0]["payload"]["kind"], json!("rate_limited"));
    assert_eq!(
        events[0]["payload"]["failedMessageId"],
        json!("msg-user-failed")
    );
    assert!(events[0]["payload"].get("errorMessage").is_none());

    server.stop().await;
}

fn available_key_state() -> ProviderKeyState {
    ProviderKeyState {
        configured: true,
        keychain_unavailable: false,
        verification: ProviderVerification::Verified,
    }
}

fn failed_input(session_id: &str) -> FailedTurnCutoffInput {
    FailedTurnCutoffInput {
        role: ModelRole::Mind,
        session_id: session_id.to_string(),
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        card_id: Some(entity(104)),
        stop_reason: "error".to_string(),
        error_status: Some(429),
        error_id: Some(tessik_core::OMP_ERROR_USAGE_LIMIT),
        retryable: Some(true),
        failed_message_id: Some("msg-user-failed".to_string()),
        key_state: available_key_state(),
        created_at_ms: 1_700_000_000_000,
    }
}

fn pre_request_input(session_id: &str, provider: Provider) -> PreRequestCutoffInput {
    PreRequestCutoffInput {
        session_id: session_id.to_string(),
        project_id: Some(entity(201)),
        task_id: None,
        drone_id: None,
        card_id: None,
        failed_message_id: Some("msg-pre-request".to_string()),
        provider,
        created_at_ms: 1_700_000_000_000,
    }
}

fn event_types(store: &Store) -> Vec<String> {
    store
        .events(&EventsQuery {
            limit: 100,
            ..EventsQuery::default()
        })
        .expect("events")
        .into_iter()
        .map(|event| event.event_type)
        .collect()
}

fn assert_no_publish(receiver: &mut tokio::sync::broadcast::Receiver<tessik_contract::Event>) {
    assert!(matches!(
        receiver.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
}

struct UnavailableKeychain;

impl Keychain for UnavailableKeychain {
    fn store(&self, _account: &str, _secret: &Secret) -> Result<(), KeychainError> {
        Err(KeychainError::Unavailable)
    }

    fn load(&self, _account: &str) -> Result<Secret, KeychainError> {
        Err(KeychainError::Unavailable)
    }

    fn delete(&self, _account: &str) -> Result<(), KeychainError> {
        Err(KeychainError::Unavailable)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_turn_opens_cutoff_publishes_after_commit_and_keeps_transcript() {
    let (_directory, home, store) = test_home();
    let session_a = entity(10);
    let session_b = entity(11);
    open_session(
        &store,
        &session_a,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_b,
        "session-b",
        SessionKind::Drone,
        1_700_000_000_100,
    );

    let transcript_dir = home.join("sessions").join("session-a");
    std::fs::create_dir_all(&transcript_dir).expect("transcript dir");
    let transcript_path = transcript_dir.join("transcript.jsonl");
    let transcript = b"{\"type\":\"user_message\",\"content\":{\"id\":\"msg-user-failed\"}}\n";
    std::fs::write(&transcript_path, transcript).expect("write transcript");

    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(store.clone(), publisher, None);

    let outcome = service
        .record_failed_turn(failed_input(&session_a))
        .await
        .expect("record failed turn")
        .expect("cutoff opened");

    assert_eq!(outcome.cutoff.session_id, session_a);
    assert_eq!(outcome.cutoff.kind, CutoffKind::RateLimited);
    assert_eq!(outcome.cutoff.stop_reason, "error");
    assert_eq!(outcome.cutoff.error_status, Some(429));
    assert_eq!(outcome.cutoff.error_id.map(u64::from), Some(524_288));
    assert_eq!(outcome.cutoff.retryable, Some(true));
    assert_eq!(
        outcome.cutoff.failed_message_id.as_deref(),
        Some("msg-user-failed")
    );
    assert_eq!(outcome.cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(outcome.committed_events.len(), 1);
    assert_eq!(
        outcome.committed_events[0].event_type,
        EVENT_TURN_CUTOFF_OPENED
    );
    assert_eq!(outcome.committed_events[0].seq, 1);

    let published = subscriber.try_recv().expect("published opened event");
    assert_eq!(published.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(u64::from(published.seq), 1);
    assert_eq!(
        published.refs.session_id.as_deref(),
        Some(session_a.as_str())
    );
    assert_eq!(
        published.refs.project_id.as_deref(),
        Some(entity(101).as_str())
    );
    assert_eq!(
        published.refs.task_id.as_deref(),
        Some(entity(102).as_str())
    );
    assert_eq!(
        published.refs.drone_id.as_deref(),
        Some(entity(103).as_str())
    );
    assert_eq!(
        published.refs.card_id.as_deref(),
        Some(entity(104).as_str())
    );
    assert_eq!(
        published.payload.fields.get("cutoffId"),
        Some(&json!(outcome.cutoff.id))
    );
    assert_eq!(
        published.payload.fields.get("kind"),
        Some(&json!("rate_limited"))
    );
    assert_eq!(
        published.payload.fields.get("failedMessageId"),
        Some(&json!("msg-user-failed"))
    );
    assert_eq!(
        published.payload.fields.get("stopReason"),
        Some(&json!("error"))
    );
    assert_eq!(
        published.payload.fields.get("errorStatus"),
        Some(&json!(429))
    );
    assert_eq!(
        published.payload.fields.get("errorId"),
        Some(&json!(524_288))
    );
    assert_eq!(
        published.payload.fields.get("retryable"),
        Some(&json!(true))
    );
    assert!(!published.payload.fields.contains_key("errorMessage"));
    assert!(ACTIVITY_VISIBLE_EVENT_TYPES.contains(&published.event_type.as_str()));
    assert_no_publish(&mut subscriber);

    assert_eq!(
        store.get_open_turn_cutoff(&session_a).expect("open lookup"),
        Some(outcome.cutoff.clone())
    );
    assert!(!store.session_is_paused(&session_b).expect("session b"));
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 1);
    assert_eq!(snapshot.sessions.len(), 2);
    assert!(snapshot.sessions[0].paused);
    assert!(!snapshot.sessions[1].paused);
    assert_eq!(
        std::fs::read(&transcript_path).expect("read transcript"),
        transcript
    );
    assert_eq!(
        event_types(&store),
        vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aborted_and_length_turns_open_no_cutoff_and_publish_nothing() {
    let (_directory, _home, store) = test_home();
    let session = entity(20);
    open_session(
        &store,
        &session,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(store.clone(), publisher, None);

    for stop_reason in ["aborted", "length"] {
        let mut input = failed_input(&session);
        input.stop_reason = stop_reason.to_string();
        let outcome = service
            .record_failed_turn(input)
            .await
            .expect("record failed turn");
        assert!(outcome.is_none(), "{stop_reason} must not open a cutoff");
    }

    assert_eq!(store.snapshot().expect("snapshot").seq, 0);
    assert_eq!(store.get_open_turn_cutoff(&session).expect("lookup"), None);
    assert!(!store.session_is_paused(&session).expect("paused"));
    assert!(event_types(&store).is_empty());
    assert_no_publish(&mut subscriber);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_turn_classification_uses_only_typed_fields_and_keeps_failed_message_id() {
    let (_directory, _home, store) = test_home();
    let session_unknown = entity(30);
    let session_missing = entity(31);
    open_session(
        &store,
        &session_unknown,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_missing,
        "session-b",
        SessionKind::Drone,
        1_700_000_000_100,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(store.clone(), publisher, None);

    let mut unknown = failed_input(&session_unknown);
    unknown.error_status = None;
    unknown.error_id = None;
    unknown.retryable = None;
    unknown.failed_message_id = Some("msg-typed-user".to_string());
    let outcome = service
        .record_failed_turn(unknown)
        .await
        .expect("record")
        .expect("unknown cutoff");
    assert_eq!(outcome.cutoff.kind, CutoffKind::Unknown);
    assert_eq!(
        outcome.cutoff.failed_message_id.as_deref(),
        Some("msg-typed-user")
    );
    let published = subscriber.try_recv().expect("published unknown event");
    assert_eq!(
        published.payload.fields.get("kind"),
        Some(&json!("unknown"))
    );
    assert_eq!(
        published.payload.fields.get("failedMessageId"),
        Some(&json!("msg-typed-user"))
    );
    assert!(!published.payload.fields.contains_key("errorMessage"));

    let mut missing = failed_input(&session_missing);
    missing.key_state = ProviderKeyState {
        configured: false,
        keychain_unavailable: false,
        verification: ProviderVerification::Unverified,
    };
    let outcome = service
        .record_failed_turn(missing)
        .await
        .expect("record")
        .expect("auth missing cutoff");
    assert_eq!(outcome.cutoff.kind, CutoffKind::AuthMissing);
    assert_eq!(outcome.cutoff.error_status, Some(429));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_open_conflict_publishes_nothing_and_keeps_one_row() {
    let (_directory, _home, store) = test_home();
    let session = entity(40);
    open_session(
        &store,
        &session,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(store.clone(), publisher, None);

    let first = service
        .record_failed_turn(failed_input(&session))
        .await
        .expect("record")
        .expect("first cutoff");
    let first_published = subscriber.try_recv().expect("first published");
    assert_eq!(first_published.event_type, EVENT_TURN_CUTOFF_OPENED);

    let mut duplicate = failed_input(&session);
    duplicate.stop_reason = "error".to_string();
    duplicate.error_status = Some(529);
    duplicate.retryable = Some(false);
    let error = service
        .record_failed_turn(duplicate)
        .await
        .expect_err("duplicate must be refused");
    assert!(
        matches!(error, TurnCutoffError::Conflict),
        "unexpected: {error:?}"
    );

    assert_no_publish(&mut subscriber);
    assert_eq!(
        store.get_open_turn_cutoff(&session).expect("lookup"),
        Some(first.cutoff)
    );
    assert_eq!(
        event_types(&store),
        vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
    );
    assert_eq!(store.snapshot().expect("snapshot").seq, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolve_and_dismiss_clear_pause_publish_events_and_refuse_repeats() {
    let (_directory, home, store) = test_home();
    let session_a = entity(50);
    let session_b = entity(51);
    open_session(
        &store,
        &session_a,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_b,
        "session-b",
        SessionKind::Drone,
        1_700_000_000_100,
    );
    let publisher = EventPublisher::new(16);
    let service = TurnCutoffService::new(store.clone(), publisher.clone(), None);

    let opened_a = service
        .record_failed_turn(failed_input(&session_a))
        .await
        .expect("record a")
        .expect("opened a");
    let mut opened_b_input = failed_input(&session_b);
    opened_b_input.created_at_ms = 1_700_000_000_100;
    let opened_b = service
        .record_failed_turn(opened_b_input)
        .await
        .expect("record b")
        .expect("opened b");

    let server = start_hub(&home, store.clone()).await;
    let mut subscriber = publisher.subscribe();

    let resolved = service
        .resolve_cutoff(&opened_a.cutoff.id, 1_700_000_001_000)
        .await
        .expect("resolve a");
    assert_eq!(resolved.cutoff.status, TurnCutoffStatus::Resolved);
    assert_eq!(
        resolved.cutoff.resolved_at.as_deref(),
        Some("2023-11-14T22:13:21.000Z")
    );
    assert_eq!(resolved.committed_events.len(), 1);
    assert_eq!(
        resolved.committed_events[0].event_type,
        EVENT_TURN_CUTOFF_RESOLVED
    );
    let published = subscriber.try_recv().expect("published resolved");
    assert_eq!(published.event_type, EVENT_TURN_CUTOFF_RESOLVED);
    assert_eq!(
        published.payload.fields.get("cutoffId"),
        Some(&json!(opened_a.cutoff.id))
    );
    assert_no_publish(&mut subscriber);

    let snapshot = get_json(server.port, "/api/snapshot");
    assert_eq!(snapshot["sessions"][0]["paused"], json!(false));
    assert_eq!(snapshot["sessions"][0]["openCutoff"], json!(null));
    assert_eq!(snapshot["sessions"][1]["paused"], json!(true));
    assert_eq!(
        snapshot["sessions"][1]["openCutoff"]["id"],
        json!(opened_b.cutoff.id)
    );

    let error = service
        .resolve_cutoff(&opened_a.cutoff.id, 1_700_000_001_500)
        .await
        .expect_err("repeat resolve refused");
    assert!(
        matches!(error, TurnCutoffError::Conflict),
        "unexpected: {error:?}"
    );
    assert_no_publish(&mut subscriber);

    let dismissed = service
        .dismiss_cutoff(&opened_b.cutoff.id, 1_700_000_002_000)
        .await
        .expect("dismiss b");
    assert_eq!(dismissed.cutoff.status, TurnCutoffStatus::Dismissed);
    assert_eq!(
        dismissed.cutoff.resolved_at.as_deref(),
        Some("2023-11-14T22:13:22.000Z")
    );
    assert_eq!(
        dismissed.committed_events[0].event_type,
        EVENT_TURN_CUTOFF_DISMISSED
    );
    let published = subscriber.try_recv().expect("published dismissed");
    assert_eq!(published.event_type, EVENT_TURN_CUTOFF_DISMISSED);
    assert_eq!(
        published.payload.fields.get("cutoffId"),
        Some(&json!(opened_b.cutoff.id))
    );
    assert_no_publish(&mut subscriber);

    let snapshot = get_json(server.port, "/api/snapshot");
    assert_eq!(snapshot["sessions"][0]["paused"], json!(false));
    assert_eq!(snapshot["sessions"][0]["openCutoff"], json!(null));
    assert_eq!(snapshot["sessions"][1]["paused"], json!(false));
    assert_eq!(snapshot["sessions"][1]["openCutoff"], json!(null));

    let error = service
        .dismiss_cutoff(&opened_b.cutoff.id, 1_700_000_002_500)
        .await
        .expect_err("repeat dismiss refused");
    assert!(
        matches!(error, TurnCutoffError::Conflict),
        "unexpected: {error:?}"
    );
    assert_no_publish(&mut subscriber);

    let missing = service
        .resolve_cutoff(&entity(404), 1_700_000_003_000)
        .await
        .expect_err("missing cutoff refused");
    assert!(matches!(
        missing,
        TurnCutoffError::Store(StoreError::NotFound)
    ));

    assert_eq!(
        event_types(&store),
        vec![
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_TURN_CUTOFF_RESOLVED.to_string(),
            EVENT_TURN_CUTOFF_DISMISSED.to_string(),
        ]
    );
    assert_eq!(store.snapshot().expect("snapshot").seq, 4);

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pre_request_missing_key_and_unavailable_keychain_open_auth_missing() {
    let (_directory, _home, store) = test_home();
    let session_missing = entity(60);
    let session_unavailable = entity(61);
    let session_unsupported = entity(62);
    open_session(
        &store,
        &session_missing,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_unavailable,
        "session-b",
        SessionKind::Drone,
        1_700_000_000_100,
    );
    open_session(
        &store,
        &session_unsupported,
        "session-c",
        SessionKind::Drone,
        1_700_000_000_200,
    );
    let publisher = EventPublisher::new(16);

    let missing_keychain: Arc<dyn Keychain + Send + Sync> = Arc::new(MemoryKeychain::new());
    let service = TurnCutoffService::new(store.clone(), publisher.clone(), Some(missing_keychain));
    let mut subscriber = publisher.subscribe();
    let outcome = service
        .check_pre_request(pre_request_input(&session_missing, Provider::Deepseek))
        .await
        .expect("pre-request check")
        .expect("auth missing cutoff");
    assert_eq!(outcome.cutoff.kind, CutoffKind::AuthMissing);
    assert_eq!(outcome.cutoff.stop_reason, PRE_REQUEST_STOP_REASON);
    assert_eq!(outcome.cutoff.error_status, None);
    assert_eq!(outcome.cutoff.error_id, None);
    assert_eq!(outcome.cutoff.retryable, None);
    assert_eq!(
        outcome.cutoff.failed_message_id.as_deref(),
        Some("msg-pre-request")
    );
    let published = subscriber.try_recv().expect("published auth_missing");
    assert_eq!(published.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(
        published.payload.fields.get("kind"),
        Some(&json!("auth_missing"))
    );
    assert_eq!(
        published.payload.fields.get("stopReason"),
        Some(&json!(PRE_REQUEST_STOP_REASON))
    );
    assert!(!published.payload.fields.contains_key("errorStatus"));
    assert!(!published.payload.fields.contains_key("errorId"));
    assert!(!published.payload.fields.contains_key("retryable"));
    assert!(store.session_is_paused(&session_missing).expect("paused"));

    let unavailable_keychain: Arc<dyn Keychain + Send + Sync> = Arc::new(UnavailableKeychain);
    let unavailable_service =
        TurnCutoffService::new(store.clone(), publisher, Some(unavailable_keychain));
    let outcome = unavailable_service
        .check_pre_request(pre_request_input(&session_unavailable, Provider::Zai))
        .await
        .expect("pre-request check")
        .expect("auth missing cutoff");
    assert_eq!(outcome.cutoff.kind, CutoffKind::AuthMissing);
    assert!(
        store
            .session_is_paused(&session_unavailable)
            .expect("paused")
    );

    let error = service
        .check_pre_request(pre_request_input(&session_unsupported, Provider::LocalJev))
        .await
        .expect_err("local jev has no chat keychain account");
    assert!(
        matches!(error, TurnCutoffError::UnsupportedProvider),
        "unexpected: {error:?}"
    );
    assert!(
        !store
            .session_is_paused(&session_unsupported)
            .expect("unsupported unpaused")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pre_request_rejected_verification_opens_auth_rejected_without_leaking_key() {
    let (_directory, _home, store) = test_home();
    let session_rejected = entity(70);
    let session_absent = entity(71);
    open_session(
        &store,
        &session_rejected,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_absent,
        "session-b",
        SessionKind::Drone,
        1_700_000_000_100,
    );

    let keychain = Arc::new(MemoryKeychain::new());
    let secret = Secret::new("sk-pre-request-secret-sentinel-123456");
    keychain.store("zai", &secret).expect("store key");
    store
        .set_setting(
            "provider_status",
            r#"{"zai":{"verification":"rejected","checkedAt":1700000000000}}"#,
            1_700_000_000_000,
        )
        .expect("seed provider status");

    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(
        store.clone(),
        publisher,
        Some(Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>),
    );

    let outcome = service
        .check_pre_request(pre_request_input(&session_rejected, Provider::Zai))
        .await
        .expect("pre-request check")
        .expect("auth rejected cutoff");
    assert_eq!(outcome.cutoff.kind, CutoffKind::AuthRejected);
    let published = subscriber.try_recv().expect("published auth_rejected");
    assert_eq!(
        published.payload.fields.get("kind"),
        Some(&json!("auth_rejected"))
    );
    let serialized = serde_json::to_string(&published).expect("serialize event");
    assert!(!serialized.contains(secret.expose_secret()));
    assert!(store.session_is_paused(&session_rejected).expect("paused"));

    let snapshot = store.snapshot().expect("snapshot");
    let serialized_snapshot = serde_json::to_string(&(snapshot.settings, snapshot.sessions))
        .expect("serialize snapshot projection");
    assert!(!serialized_snapshot.contains(secret.expose_secret()));

    keychain.delete("zai").expect("delete zai key");
    let mut absent_input = pre_request_input(&session_absent, Provider::Zai);
    absent_input.created_at_ms = 1_700_000_000_100;
    let outcome = service
        .check_pre_request(absent_input)
        .await
        .expect("pre-request check")
        .expect("auth missing cutoff");
    assert_eq!(outcome.cutoff.kind, CutoffKind::AuthMissing);
}

struct ManualClock {
    now_ms: AtomicI64,
    sender: watch::Sender<i64>,
    waiters: watch::Sender<usize>,
}

impl ManualClock {
    fn new(now_ms: i64) -> Arc<Self> {
        let (sender, _receiver) = watch::channel(now_ms);
        let (waiters, _receiver) = watch::channel(0usize);
        Arc::new(Self {
            now_ms: AtomicI64::new(now_ms),
            sender,
            waiters,
        })
    }

    fn advance_to(&self, at_ms: i64) {
        self.now_ms.store(at_ms, Ordering::SeqCst);
        let _ = self.sender.send_replace(at_ms);
    }

    fn waiter_count(&self) -> usize {
        *self.waiters.borrow()
    }

    async fn wait_for_waiter(&self) {
        let mut receiver = self.waiters.subscribe();
        loop {
            if *receiver.borrow_and_update() > 0 {
                return;
            }
            receiver
                .changed()
                .await
                .expect("clock waiter channel closed");
        }
    }

    async fn wait_for_no_waiters(&self) {
        let mut receiver = self.waiters.subscribe();
        loop {
            if *receiver.borrow_and_update() == 0 {
                return;
            }
            receiver
                .changed()
                .await
                .expect("clock waiter channel closed");
        }
    }
}

impl TurnRetryClock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }

    fn wait_until_ms(&self, at_ms: i64) -> Pin<Box<dyn Future<Output = ()> + Send + 'static>> {
        struct WaiterGuard(watch::Sender<usize>);
        impl Drop for WaiterGuard {
            fn drop(&mut self) {
                self.0.send_modify(|count| *count = count.saturating_sub(1));
            }
        }
        self.waiters.send_modify(|count| *count += 1);
        let guard = WaiterGuard(self.waiters.clone());
        let mut receiver = self.sender.subscribe();
        Box::pin(async move {
            let _guard = guard;
            loop {
                if *receiver.borrow_and_update() >= at_ms {
                    break;
                }
                if receiver.changed().await.is_err() {
                    break;
                }
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ObservedControlCall {
    call: String,
    open_cutoff_present: bool,
    event_types: Vec<String>,
}

struct FakeControlState {
    calls: Vec<String>,
    observations: Vec<ObservedControlCall>,
    compact_results: VecDeque<Result<(), TurnRetryControlError>>,
    retry_results: VecDeque<Result<(), TurnRetryControlError>>,
    default_compact: Result<(), TurnRetryControlError>,
    default_retry: Result<(), TurnRetryControlError>,
    store: Store,
}

struct FakeControl {
    state: Mutex<FakeControlState>,
    calls_changed: watch::Sender<usize>,
}

impl FakeControl {
    fn new(store: Store) -> Arc<Self> {
        let (calls_changed, _receiver) = watch::channel(0usize);
        Arc::new(Self {
            state: Mutex::new(FakeControlState {
                calls: Vec::new(),
                observations: Vec::new(),
                compact_results: VecDeque::new(),
                retry_results: VecDeque::new(),
                default_compact: Ok(()),
                default_retry: Ok(()),
                store,
            }),
            calls_changed,
        })
    }

    fn script_compact(&self, result: Result<(), TurnRetryControlError>) {
        self.state
            .lock()
            .expect("lock fake control")
            .compact_results
            .push_back(result);
    }

    fn script_retry(&self, result: Result<(), TurnRetryControlError>) {
        self.state
            .lock()
            .expect("lock fake control")
            .retry_results
            .push_back(result);
    }

    fn calls(&self) -> Vec<String> {
        self.state.lock().expect("lock fake control").calls.clone()
    }

    fn observations(&self) -> Vec<ObservedControlCall> {
        self.state
            .lock()
            .expect("lock fake control")
            .observations
            .clone()
    }

    async fn wait_for_calls(&self, expected: usize) {
        let mut receiver = self.calls_changed.subscribe();
        loop {
            if *receiver.borrow_and_update() >= expected {
                return;
            }
            receiver
                .changed()
                .await
                .expect("control call channel closed");
        }
    }

    fn record_call(&self, call: String, session_id: &str) -> Result<(), TurnRetryControlError> {
        let mut state = self.state.lock().expect("lock fake control");
        state.calls.push(call.clone());
        let call_count = state.calls.len();
        let open_cutoff_present = state
            .store
            .get_open_turn_cutoff(session_id)
            .expect("open cutoff lookup")
            .is_some();
        let events = event_types(&state.store);
        state.observations.push(ObservedControlCall {
            call: call.clone(),
            open_cutoff_present,
            event_types: events,
        });
        let result = if call.starts_with("compact:") {
            let default = state.default_compact.clone();
            state.compact_results.pop_front().unwrap_or(default)
        } else {
            let default = state.default_retry.clone();
            state.retry_results.pop_front().unwrap_or(default)
        };
        drop(state);
        self.calls_changed.send_replace(call_count);
        result
    }
}

impl TurnRetryControl for FakeControl {
    fn compact(&self, session_id: &str) -> Result<(), TurnRetryControlError> {
        self.record_call(format!("compact:{session_id}"), session_id)
    }

    fn retry_last_turn(&self, session_id: &str) -> Result<(), TurnRetryControlError> {
        self.record_call(format!("retry:{session_id}"), session_id)
    }
}

fn transient_input(session_id: &str) -> FailedTurnCutoffInput {
    let mut input = failed_input(session_id);
    input.stop_reason = "error".to_string();
    input.error_status = None;
    input.error_id = Some(OMP_ERROR_TRANSIENT);
    input.retryable = Some(true);
    input
}

fn context_overflow_input(session_id: &str) -> FailedTurnCutoffInput {
    let mut input = failed_input(session_id);
    input.stop_reason = "error".to_string();
    input.card_id = None;
    input.error_status = None;
    input.error_id = Some(OMP_ERROR_CONTEXT_OVERFLOW);
    input.retryable = None;
    input
}

async fn with_timeout<F: Future>(future: F, label: &str) -> F::Output {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .unwrap_or_else(|_| panic!("timed out: {label}"))
}

#[tokio::test(flavor = "current_thread")]
async fn first_transient_failure_retries_once_after_injected_delay_and_resolves_on_success() {
    let (_directory, home, store) = test_home();
    let session_a = entity(1000);
    let session_b = entity(1001);
    open_session(
        &store,
        &session_a,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_b,
        "session-b",
        SessionKind::Drone,
        1_700_000_000_100,
    );

    let transcript_dir = home.join("sessions").join("session-a");
    std::fs::create_dir_all(&transcript_dir).expect("transcript dir");
    let transcript_path = transcript_dir.join("transcript.jsonl");
    let transcript = b"{\"type\":\"user_message\",\"content\":{\"text\":\"retry me\"}}\n";
    std::fs::write(&transcript_path, transcript).expect("write transcript");

    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let clock = ManualClock::new(1_700_000_000_500);
    let control = FakeControl::new(store.clone());
    let service = TurnCutoffService::new(store.clone(), publisher, None)
        .with_retry_clock(clock.clone())
        .with_retry_control(control.clone());

    let outcome = service
        .record_failed_turn(transient_input(&session_a))
        .await
        .expect("record failed turn")
        .expect("cutoff opened");
    let cutoff_id = outcome.cutoff.id.clone();
    assert_eq!(outcome.cutoff.kind, CutoffKind::NetworkTransient);
    let opened = subscriber.try_recv().expect("opened event published");
    assert_eq!(opened.event_type, EVENT_TURN_CUTOFF_OPENED);

    with_timeout(
        clock.wait_for_waiter(),
        "scheduled transient retry registered its wait",
    )
    .await;
    assert_eq!(clock.waiter_count(), 1);
    assert!(store.session_is_paused(&session_a).expect("paused a"));
    assert!(!store.session_is_paused(&session_b).expect("paused b"));
    assert!(
        control.calls().is_empty(),
        "control must not run before retry_at_ms: {:?}",
        control.calls()
    );
    assert_no_publish(&mut subscriber);
    assert_eq!(
        std::fs::read(&transcript_path).expect("read transcript"),
        transcript
    );

    let retry_at_ms = 1_700_000_000_500 + NETWORK_TRANSIENT_RETRY_DELAY_MS;
    clock.advance_to(retry_at_ms);
    with_timeout(control.wait_for_calls(1), "transient retry command").await;
    assert_eq!(control.calls(), vec![format!("retry:{session_a}")]);
    assert_eq!(
        store
            .get_open_turn_cutoff(&session_a)
            .expect("open lookup")
            .expect("cutoff stays open until success event")
            .id,
        cutoff_id
    );
    assert!(store.session_is_paused(&session_a).expect("still paused"));
    assert_eq!(
        event_types(&store),
        vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
    );
    assert_no_publish(&mut subscriber);

    let resolved = service
        .record_retry_succeeded(&session_a)
        .await
        .expect("record retry success")
        .expect("resolved cutoff");
    assert_eq!(resolved.cutoff.id, cutoff_id);
    assert_eq!(resolved.cutoff.status, TurnCutoffStatus::Resolved);
    assert_eq!(
        resolved.cutoff.resolved_at.as_deref(),
        Some("2023-11-14T22:13:22.500Z")
    );
    assert_eq!(resolved.committed_events.len(), 1);
    assert_eq!(
        resolved.committed_events[0].event_type,
        EVENT_TURN_CUTOFF_RESOLVED
    );
    let resolved_event = subscriber.try_recv().expect("resolved event published");
    assert_eq!(resolved_event.event_type, EVENT_TURN_CUTOFF_RESOLVED);
    assert_eq!(
        resolved_event.payload.fields.get("cutoffId"),
        Some(&json!(cutoff_id))
    );
    assert_no_publish(&mut subscriber);

    assert_eq!(
        service
            .record_retry_succeeded(&session_a)
            .await
            .expect("repeat success is a no-op"),
        None
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff lookup")
        .expect("cutoff row");
    assert_eq!(cutoff.status, TurnCutoffStatus::Resolved);
    assert!(!store.session_is_paused(&session_a).expect("unpaused a"));
    assert!(!store.session_is_paused(&session_b).expect("unpaused b"));
    assert_eq!(
        event_types(&store),
        vec![
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_TURN_CUTOFF_RESOLVED.to_string(),
        ]
    );
    assert_eq!(
        std::fs::read(&transcript_path).expect("read transcript"),
        transcript
    );

    let observations = control.observations();
    assert_eq!(observations.len(), 1);
    assert!(observations[0].open_cutoff_present);
    assert_eq!(
        observations[0].event_types,
        vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
    );
    assert!(service.recovery_for(&cutoff_id).is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn second_transient_failure_stops_without_third_attempt() {
    let (_directory, _home, store) = test_home();
    let session = entity(1100);
    open_session(
        &store,
        &session,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let clock = ManualClock::new(1_700_000_000_000);
    let control = FakeControl::new(store.clone());
    let service = TurnCutoffService::new(store.clone(), publisher, None)
        .with_retry_clock(clock.clone())
        .with_retry_control(control.clone());

    let outcome = service
        .record_failed_turn(transient_input(&session))
        .await
        .expect("record failed turn")
        .expect("cutoff opened");
    let cutoff_id = outcome.cutoff.id.clone();
    let opened = subscriber.try_recv().expect("opened event published");
    assert_eq!(opened.event_type, EVENT_TURN_CUTOFF_OPENED);
    with_timeout(clock.wait_for_waiter(), "scheduled transient retry wait").await;

    let retry_at_ms = 1_700_000_000_000 + NETWORK_TRANSIENT_RETRY_DELAY_MS;
    clock.advance_to(retry_at_ms);
    with_timeout(control.wait_for_calls(1), "transient retry command").await;
    assert_eq!(control.calls(), vec![format!("retry:{session}")]);
    assert_eq!(
        store
            .get_open_turn_cutoff(&session)
            .expect("open lookup")
            .expect("still open after command ack")
            .id,
        cutoff_id
    );

    let second = service
        .record_failed_turn(transient_input(&session))
        .await
        .expect("retry failure is handled without conflict")
        .expect("existing cutoff returned");
    assert_eq!(second.cutoff.id, cutoff_id);
    assert_eq!(second.cutoff.status, TurnCutoffStatus::Open);
    assert!(second.committed_events.is_empty());

    assert_eq!(control.calls(), vec![format!("retry:{session}")]);
    assert_eq!(
        service.recovery_for(&cutoff_id),
        Some(TurnCutoffRecovery {
            kind: CutoffKind::NetworkTransient,
            path: RecoveryPath::RetryTurn,
        })
    );
    let open = store
        .get_open_turn_cutoff(&session)
        .expect("open lookup")
        .expect("cutoff remains open");
    assert_eq!(open.id, cutoff_id);
    assert_eq!(open.status, TurnCutoffStatus::Open);
    assert_eq!(open.resolved_at, None);
    assert!(store.session_is_paused(&session).expect("stays paused"));
    assert_eq!(
        event_types(&store),
        vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
    );
    assert_no_publish(&mut subscriber);
    assert_eq!(clock.waiter_count(), 0);

    clock.advance_to(retry_at_ms + 30_000);
    assert_eq!(control.calls(), vec![format!("retry:{session}")]);
    assert_no_publish(&mut subscriber);
    assert_eq!(
        service
            .record_retry_succeeded(&session)
            .await
            .expect("stopped retry success is a no-op"),
        None
    );
    assert_eq!(
        event_types(&store),
        vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
    );

    let observations = control.observations();
    assert_eq!(observations.len(), 1);
    assert!(observations[0].open_cutoff_present);
    assert_eq!(
        observations[0].event_types,
        vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn auth_rate_and_unknown_failures_perform_zero_automatic_retries() {
    let (_directory, _home, store) = test_home();
    let auth_missing = entity(1200);
    let auth_rejected = entity(1201);
    let rate_limited = entity(1202);
    let unknown = entity(1203);
    for (session, dir, created_at_ms) in [
        (&auth_missing, "session-a", 1_700_000_000_000),
        (&auth_rejected, "session-b", 1_700_000_000_100),
        (&rate_limited, "session-c", 1_700_000_000_200),
        (&unknown, "session-d", 1_700_000_000_300),
    ] {
        open_session(&store, session, dir, SessionKind::Mind, created_at_ms);
    }

    let mut missing = failed_input(&auth_missing);
    missing.key_state = ProviderKeyState {
        configured: false,
        keychain_unavailable: false,
        verification: ProviderVerification::Unverified,
    };
    let mut rejected = failed_input(&auth_rejected);
    rejected.error_status = Some(401);
    rejected.error_id = None;
    rejected.retryable = Some(false);
    let rate = failed_input(&rate_limited);
    let mut unknown_input = failed_input(&unknown);
    unknown_input.error_status = None;
    unknown_input.error_id = None;
    unknown_input.retryable = None;

    let cases = [
        (
            auth_missing.clone(),
            missing,
            CutoffKind::AuthMissing,
            RecoveryPath::OpenProviderSettings,
        ),
        (
            auth_rejected.clone(),
            rejected,
            CutoffKind::AuthRejected,
            RecoveryPath::OpenProviderSettings,
        ),
        (
            rate_limited.clone(),
            rate,
            CutoffKind::RateLimited,
            RecoveryPath::RetryTurn,
        ),
        (
            unknown.clone(),
            unknown_input,
            CutoffKind::Unknown,
            RecoveryPath::RetryTurn,
        ),
    ];

    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let clock = ManualClock::new(1_700_000_000_500);
    let control = FakeControl::new(store.clone());
    let service = TurnCutoffService::new(store.clone(), publisher, None)
        .with_retry_clock(clock.clone())
        .with_retry_control(control.clone());

    let mut opened = Vec::new();
    for (session, input, kind, path) in cases {
        let outcome = service
            .record_failed_turn(input)
            .await
            .expect("record failed turn")
            .expect("cutoff opened");
        assert_eq!(outcome.cutoff.kind, kind);
        let event = subscriber.try_recv().expect("opened event published");
        assert_eq!(event.event_type, EVENT_TURN_CUTOFF_OPENED);
        assert_eq!(
            service.recovery_for(&outcome.cutoff.id),
            Some(TurnCutoffRecovery { kind, path })
        );
        assert_eq!(clock.waiter_count(), 0);
        opened.push((session, outcome.cutoff.id));
    }

    clock.advance_to(1_700_000_010_500);
    assert!(control.calls().is_empty(), "{:?}", control.calls());
    assert_no_publish(&mut subscriber);
    assert_eq!(
        event_types(&store),
        vec![EVENT_TURN_CUTOFF_OPENED.to_string(); 4]
    );
    for (session, cutoff_id) in opened {
        assert!(store.session_is_paused(&session).expect("paused"));
        assert_eq!(
            store
                .get_open_turn_cutoff(&session)
                .expect("open lookup")
                .expect("cutoff open")
                .id,
            cutoff_id
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn sub_mind_failed_turn_is_noop_with_no_mutation_and_no_retry() {
    let (_directory, _home, store) = test_home();
    let session = entity(1250);
    open_session(
        &store,
        &session,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let clock = ManualClock::new(1_700_000_000_500);
    let control = FakeControl::new(store.clone());
    let service = TurnCutoffService::new(store.clone(), publisher, None)
        .with_retry_clock(clock.clone())
        .with_retry_control(control.clone());

    let mut sub_mind = transient_input(&session);
    sub_mind.role = ModelRole::SubMind;
    let outcome = service
        .record_failed_turn(sub_mind)
        .await
        .expect("sub-mind failure is a no-op");
    assert!(outcome.is_none());

    assert_eq!(store.snapshot().expect("snapshot").seq, 0);
    assert_eq!(
        store.get_open_turn_cutoff(&session).expect("open lookup"),
        None
    );
    assert!(!store.session_is_paused(&session).expect("unpaused"));
    assert!(event_types(&store).is_empty());
    assert_no_publish(&mut subscriber);
    assert_eq!(clock.waiter_count(), 0);
    assert!(control.calls().is_empty());

    clock.advance_to(1_700_000_005_000);
    assert!(control.calls().is_empty());
    assert_eq!(store.snapshot().expect("snapshot").seq, 0);
}

#[tokio::test(flavor = "current_thread")]
async fn context_overflow_runs_compact_then_one_retry_without_card_and_resolves() {
    let (_directory, _home, store) = test_home();
    let session = entity(1300);
    open_session(
        &store,
        &session,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let clock = ManualClock::new(1_700_000_000_500);
    let control = FakeControl::new(store.clone());
    let service = TurnCutoffService::new(store.clone(), publisher, None)
        .with_retry_clock(clock.clone())
        .with_retry_control(control.clone());

    let outcome = service
        .record_failed_turn(context_overflow_input(&session))
        .await
        .expect("record failed turn")
        .expect("cutoff opened");
    let cutoff_id = outcome.cutoff.id.clone();
    assert_eq!(outcome.cutoff.kind, CutoffKind::ContextOverflow);
    assert_eq!(
        control.calls(),
        vec![format!("compact:{session}"), format!("retry:{session}")]
    );

    let opened = subscriber.try_recv().expect("opened event published");
    assert_eq!(opened.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_no_publish(&mut subscriber);
    assert_eq!(
        store
            .get_open_turn_cutoff(&session)
            .expect("open lookup")
            .expect("cutoff stays open until success event")
            .id,
        cutoff_id
    );
    assert!(store.session_is_paused(&session).expect("still paused"));
    assert_eq!(clock.waiter_count(), 0);

    let resolved = service
        .record_retry_succeeded(&session)
        .await
        .expect("record retry success")
        .expect("resolved cutoff");
    assert_eq!(resolved.cutoff.id, cutoff_id);
    assert_eq!(resolved.cutoff.status, TurnCutoffStatus::Resolved);
    assert_eq!(
        resolved.cutoff.resolved_at.as_deref(),
        Some("2023-11-14T22:13:20.500Z")
    );
    let resolved_event = subscriber.try_recv().expect("resolved event published");
    assert_eq!(resolved_event.event_type, EVENT_TURN_CUTOFF_RESOLVED);
    assert_eq!(
        resolved_event.payload.fields.get("cutoffId"),
        Some(&json!(cutoff_id))
    );
    assert_no_publish(&mut subscriber);

    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff lookup")
        .expect("cutoff row");
    assert_eq!(cutoff.status, TurnCutoffStatus::Resolved);
    assert!(!store.session_is_paused(&session).expect("unpaused"));
    assert_eq!(
        event_types(&store),
        vec![
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_TURN_CUTOFF_RESOLVED.to_string(),
        ]
    );
    assert!(store.snapshot().expect("snapshot").cards.is_empty());
    assert!(service.recovery_for(&cutoff_id).is_none());

    let observations = control.observations();
    assert_eq!(observations.len(), 2);
    assert_eq!(observations[0].call, format!("compact:{session}"));
    assert_eq!(observations[1].call, format!("retry:{session}"));
    for observation in observations {
        assert!(observation.open_cutoff_present);
        assert_eq!(
            observation.event_types,
            vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn context_overflow_stops_after_compact_or_retry_failure_and_keeps_cutoff_open() {
    let (_directory, _home, store) = test_home();
    let retry_fails_overflow = entity(1400);
    let retry_fails_rate = entity(1401);
    let compact_fails = entity(1402);
    let retry_command_fails = entity(1403);
    for (session, dir, created_at_ms) in [
        (&retry_fails_overflow, "session-a", 1_700_000_000_000),
        (&retry_fails_rate, "session-b", 1_700_000_000_100),
        (&compact_fails, "session-c", 1_700_000_000_200),
        (&retry_command_fails, "session-d", 1_700_000_000_300),
    ] {
        open_session(&store, session, dir, SessionKind::Mind, created_at_ms);
    }
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let clock = ManualClock::new(1_700_000_000_500);
    let control = FakeControl::new(store.clone());
    let service = TurnCutoffService::new(store.clone(), publisher, None)
        .with_retry_clock(clock.clone())
        .with_retry_control(control.clone());

    let first = service
        .record_failed_turn(context_overflow_input(&retry_fails_overflow))
        .await
        .expect("record retry-fail overflow")
        .expect("cutoff opened");
    let first_event = subscriber.try_recv().expect("first opened");
    assert_eq!(first_event.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(control.calls().len(), 2);
    let retried_overflow = service
        .record_failed_turn(context_overflow_input(&retry_fails_overflow))
        .await
        .expect("overflow retry failure handled without conflict")
        .expect("existing cutoff returned");
    assert_eq!(retried_overflow.cutoff.id, first.cutoff.id);
    assert!(retried_overflow.committed_events.is_empty());
    assert_eq!(control.calls().len(), 2);
    assert_eq!(
        service.recovery_for(&first.cutoff.id),
        Some(TurnCutoffRecovery {
            kind: CutoffKind::ContextOverflow,
            path: RecoveryPath::StartNewSession,
        })
    );

    let second = service
        .record_failed_turn(context_overflow_input(&retry_fails_rate))
        .await
        .expect("record second overflow")
        .expect("cutoff opened");
    let second_event = subscriber.try_recv().expect("second opened");
    assert_eq!(second_event.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(control.calls().len(), 4);
    let mut rate_failure = failed_input(&retry_fails_rate);
    rate_failure.card_id = None;
    let retried_rate = service
        .record_failed_turn(rate_failure)
        .await
        .expect("rate-limit retry failure handled without conflict")
        .expect("existing cutoff returned");
    assert_eq!(retried_rate.cutoff.id, second.cutoff.id);
    assert!(retried_rate.committed_events.is_empty());
    assert_eq!(control.calls().len(), 4);
    assert_eq!(
        service.recovery_for(&second.cutoff.id),
        Some(TurnCutoffRecovery {
            kind: CutoffKind::RateLimited,
            path: RecoveryPath::RetryTurn,
        })
    );

    control.script_compact(Err(TurnRetryControlError::Unavailable));
    let third = service
        .record_failed_turn(context_overflow_input(&compact_fails))
        .await
        .expect("record compact-fail overflow")
        .expect("cutoff opened");
    let third_event = subscriber.try_recv().expect("third opened");
    assert_eq!(third_event.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(
        service.recovery_for(&third.cutoff.id),
        Some(TurnCutoffRecovery {
            kind: CutoffKind::ContextOverflow,
            path: RecoveryPath::StartNewSession,
        })
    );

    control.script_retry(Err(TurnRetryControlError::CommandFailed));
    let fourth = service
        .record_failed_turn(context_overflow_input(&retry_command_fails))
        .await
        .expect("record retry-command-fail overflow")
        .expect("cutoff opened");
    let fourth_event = subscriber.try_recv().expect("fourth opened");
    assert_eq!(fourth_event.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(
        service.recovery_for(&fourth.cutoff.id),
        Some(TurnCutoffRecovery {
            kind: CutoffKind::ContextOverflow,
            path: RecoveryPath::StartNewSession,
        })
    );

    assert_eq!(
        control.calls(),
        vec![
            format!("compact:{retry_fails_overflow}"),
            format!("retry:{retry_fails_overflow}"),
            format!("compact:{retry_fails_rate}"),
            format!("retry:{retry_fails_rate}"),
            format!("compact:{compact_fails}"),
            format!("compact:{retry_command_fails}"),
            format!("retry:{retry_command_fails}"),
        ]
    );
    assert_eq!(clock.waiter_count(), 0);
    for (outcome, session) in [
        (first, retry_fails_overflow.clone()),
        (second, retry_fails_rate.clone()),
        (third, compact_fails.clone()),
        (fourth, retry_command_fails.clone()),
    ] {
        let open = store
            .get_open_turn_cutoff(&session)
            .expect("open lookup")
            .expect("cutoff remains open");
        assert_eq!(open.id, outcome.cutoff.id);
        assert_eq!(open.resolved_at, None);
        assert!(store.session_is_paused(&session).expect("paused"));
    }
    assert_eq!(
        event_types(&store),
        vec![EVENT_TURN_CUTOFF_OPENED.to_string(); 4]
    );
    assert_no_publish(&mut subscriber);
    assert!(store.snapshot().expect("snapshot").cards.is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn dropping_service_cancels_scheduled_retry_and_fresh_service_does_not_retry_open_cutoff() {
    let (_directory, _home, store) = test_home();
    let session = entity(1500);
    open_session(
        &store,
        &session,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let clock = ManualClock::new(1_700_000_000_000);
    let control_a = FakeControl::new(store.clone());

    let cutoff_id = {
        let service_a = TurnCutoffService::new(store.clone(), publisher.clone(), None)
            .with_retry_clock(clock.clone())
            .with_retry_control(control_a.clone());
        let outcome = service_a
            .record_failed_turn(transient_input(&session))
            .await
            .expect("record failed turn")
            .expect("cutoff opened");
        let event = subscriber.try_recv().expect("opened event published");
        assert_eq!(event.event_type, EVENT_TURN_CUTOFF_OPENED);
        with_timeout(
            clock.wait_for_waiter(),
            "scheduled transient retry registered its wait",
        )
        .await;
        assert_eq!(clock.waiter_count(), 1);
        assert!(control_a.calls().is_empty());
        outcome.cutoff.id
    };
    with_timeout(
        clock.wait_for_no_waiters(),
        "scheduled retry task cancelled when service dropped",
    )
    .await;

    let control_b = FakeControl::new(store.clone());
    let service_b = TurnCutoffService::new(store.clone(), publisher, None)
        .with_retry_clock(clock.clone())
        .with_retry_control(control_b.clone());

    clock.advance_to(1_700_000_000_000 + NETWORK_TRANSIENT_RETRY_DELAY_MS);
    assert!(control_a.calls().is_empty(), "{:?}", control_a.calls());
    assert!(control_b.calls().is_empty(), "{:?}", control_b.calls());
    let open = store
        .get_open_turn_cutoff(&session)
        .expect("open lookup")
        .expect("cutoff stays open");
    assert_eq!(open.id, cutoff_id);
    assert!(store.session_is_paused(&session).expect("paused"));
    assert_eq!(
        event_types(&store),
        vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
    );
    assert_no_publish(&mut subscriber);
    assert!(service_b.recovery_for(&cutoff_id).is_none());
    assert_eq!(
        service_b
            .record_retry_succeeded(&session)
            .await
            .expect("fresh service has no retrying state"),
        None
    );
    assert!(store.session_is_paused(&session).expect("still paused"));
    assert_eq!(
        event_types(&store),
        vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
    );
    assert_no_publish(&mut subscriber);
}

#[tokio::test(flavor = "current_thread")]
async fn transient_retry_command_error_stops_without_further_attempt() {
    let (_directory, _home, store) = test_home();
    let session = entity(1550);
    open_session(
        &store,
        &session,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let clock = ManualClock::new(1_700_000_000_500);
    let control = FakeControl::new(store.clone());
    control.script_retry(Err(TurnRetryControlError::CommandFailed));
    let service = TurnCutoffService::new(store.clone(), publisher, None)
        .with_retry_clock(clock.clone())
        .with_retry_control(control.clone());

    let outcome = service
        .record_failed_turn(transient_input(&session))
        .await
        .expect("record failed turn")
        .expect("cutoff opened");
    let cutoff_id = outcome.cutoff.id.clone();
    let opened = subscriber.try_recv().expect("opened event published");
    assert_eq!(opened.event_type, EVENT_TURN_CUTOFF_OPENED);
    with_timeout(clock.wait_for_waiter(), "scheduled transient retry wait").await;

    let retry_at_ms = 1_700_000_000_500 + NETWORK_TRANSIENT_RETRY_DELAY_MS;
    clock.advance_to(retry_at_ms);
    with_timeout(control.wait_for_calls(1), "transient retry command").await;

    assert_eq!(control.calls(), vec![format!("retry:{session}")]);
    assert_eq!(
        service.recovery_for(&cutoff_id),
        Some(TurnCutoffRecovery {
            kind: CutoffKind::NetworkTransient,
            path: RecoveryPath::RetryTurn,
        })
    );
    let open = store
        .get_open_turn_cutoff(&session)
        .expect("open lookup")
        .expect("cutoff remains open");
    assert_eq!(open.id, cutoff_id);
    assert_eq!(open.resolved_at, None);
    assert!(store.session_is_paused(&session).expect("stays paused"));
    assert_eq!(
        event_types(&store),
        vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
    );
    assert_no_publish(&mut subscriber);
    assert_eq!(clock.waiter_count(), 0);

    clock.advance_to(retry_at_ms + 30_000);
    assert_eq!(control.calls(), vec![format!("retry:{session}")]);
    assert_no_publish(&mut subscriber);
    assert_eq!(
        service
            .record_retry_succeeded(&session)
            .await
            .expect("stopped retry success is a no-op"),
        None
    );
    assert_eq!(
        event_types(&store),
        vec![EVENT_TURN_CUTOFF_OPENED.to_string()]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn retry_failure_selects_recovery_path_from_final_typed_kind() {
    let scenarios = [
        (
            "rate_limited",
            Some(429),
            None,
            Some(false),
            CutoffKind::RateLimited,
            RecoveryPath::RetryTurn,
        ),
        (
            "auth_rejected",
            Some(401),
            None,
            Some(false),
            CutoffKind::AuthRejected,
            RecoveryPath::OpenProviderSettings,
        ),
        (
            "unknown",
            None,
            None,
            None,
            CutoffKind::Unknown,
            RecoveryPath::RetryTurn,
        ),
        (
            "context_overflow",
            None,
            Some(OMP_ERROR_CONTEXT_OVERFLOW),
            None,
            CutoffKind::ContextOverflow,
            RecoveryPath::StartNewSession,
        ),
    ];
    for (label, error_status, error_id, retryable, expected_kind, expected_path) in scenarios {
        let (_directory, _home, store) = test_home();
        let session = entity(1600);
        open_session(
            &store,
            &session,
            "session-a",
            SessionKind::Mind,
            1_700_000_000_000,
        );
        let publisher = EventPublisher::new(16);
        let mut subscriber = publisher.subscribe();
        let clock = ManualClock::new(1_700_000_000_500);
        let control = FakeControl::new(store.clone());
        let service = TurnCutoffService::new(store.clone(), publisher, None)
            .with_retry_clock(clock.clone())
            .with_retry_control(control.clone());

        let outcome = service
            .record_failed_turn(transient_input(&session))
            .await
            .expect("record failed turn")
            .expect("cutoff opened");
        let cutoff_id = outcome.cutoff.id.clone();
        let opened = subscriber.try_recv().expect("opened event published");
        assert_eq!(opened.event_type, EVENT_TURN_CUTOFF_OPENED);
        with_timeout(clock.wait_for_waiter(), "scheduled transient retry wait").await;

        let retry_at_ms = 1_700_000_000_500 + NETWORK_TRANSIENT_RETRY_DELAY_MS;
        clock.advance_to(retry_at_ms);
        with_timeout(control.wait_for_calls(1), "transient retry command").await;
        assert_eq!(
            control.calls(),
            vec![format!("retry:{session}")],
            "scenario {label}"
        );

        let mut failed = failed_input(&session);
        failed.stop_reason = "error".to_string();
        failed.error_status = error_status;
        failed.error_id = error_id;
        failed.retryable = retryable;
        failed.card_id = None;
        let stopped = service
            .record_failed_turn(failed)
            .await
            .expect("retry failure handled without conflict")
            .expect("existing cutoff returned");
        assert_eq!(stopped.cutoff.id, cutoff_id, "scenario {label}");
        assert!(stopped.committed_events.is_empty(), "scenario {label}");
        assert_eq!(
            service.recovery_for(&cutoff_id),
            Some(TurnCutoffRecovery {
                kind: expected_kind,
                path: expected_path,
            }),
            "scenario {label}"
        );
        assert_eq!(
            control.calls(),
            vec![format!("retry:{session}")],
            "scenario {label}"
        );
        assert_eq!(clock.waiter_count(), 0, "scenario {label}");
        assert!(
            store.session_is_paused(&session).expect("paused"),
            "scenario {label}"
        );
        assert_eq!(
            event_types(&store),
            vec![EVENT_TURN_CUTOFF_OPENED.to_string()],
            "scenario {label}"
        );
        assert_no_publish(&mut subscriber);
        clock.advance_to(retry_at_ms + 30_000);
        assert_eq!(
            control.calls(),
            vec![format!("retry:{session}")],
            "scenario {label}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pre_request_usable_key_opens_nothing() {
    let (_directory, _home, store) = test_home();
    let session_verified = entity(80);
    let session_unverified = entity(81);
    open_session(
        &store,
        &session_verified,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_unverified,
        "session-b",
        SessionKind::Drone,
        1_700_000_000_100,
    );

    let keychain = Arc::new(MemoryKeychain::new());
    keychain
        .store("deepseek", &Secret::new("sk-usable-key-sentinel"))
        .expect("store key");
    store
        .set_setting(
            "provider_status",
            r#"{"deepseek":{"verification":"verified","checkedAt":1700000000000}}"#,
            1_700_000_000_000,
        )
        .expect("seed verified status");

    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(
        store.clone(),
        publisher,
        Some(keychain as Arc<dyn Keychain + Send + Sync>),
    );

    let outcome = service
        .check_pre_request(pre_request_input(&session_verified, Provider::Deepseek))
        .await
        .expect("pre-request check");
    assert!(outcome.is_none());
    assert!(
        !store
            .session_is_paused(&session_verified)
            .expect("verified unpaused")
    );
    assert!(event_types(&store).is_empty());
    assert_eq!(store.snapshot().expect("snapshot").seq, 0);
    assert_no_publish(&mut subscriber);

    store
        .set_setting(
            "provider_status",
            r#"{"deepseek":{"verification":"unverified","checkedAt":1700000000100}}"#,
            1_700_000_000_100,
        )
        .expect("seed unverified status");
    let outcome = service
        .check_pre_request(pre_request_input(&session_unverified, Provider::Deepseek))
        .await
        .expect("pre-request check");
    assert!(outcome.is_none());
    assert!(
        !store
            .session_is_paused(&session_unverified)
            .expect("unverified unpaused")
    );
    assert!(event_types(&store).is_empty());
    assert_no_publish(&mut subscriber);
}
