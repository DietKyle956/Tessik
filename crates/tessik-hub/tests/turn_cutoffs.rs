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
    ACTIVITY_VISIBLE_EVENT_TYPES, CardAction, CardActionAuthoring, CardAuthor, CardAuthoring,
    CardEffect, CardEffectOpenProviderSettings, CardEffectRetryTurn, CardEffectStartNewSession,
    CardEffectUseOtherProvider, CardStatus, CutoffKind, EVENT_CARD_ANSWERED, EVENT_CARD_CREATED,
    EVENT_CARD_REVISED, EVENT_TURN_CUTOFF_DISMISSED, EVENT_TURN_CUTOFF_OPENED,
    EVENT_TURN_CUTOFF_RESOLVED, ModelRole, Provider, ProviderVerification, SessionKind,
    TurnCutoffStatus,
};
use tessik_core::keychain::{Keychain, KeychainError};
use tessik_core::{
    CardActionSource, CardAuthorScope, CardEffectHostFacts, MemoryKeychain,
    NETWORK_TRANSIENT_RETRY_DELAY_MS, OMP_ERROR_CONTEXT_OVERFLOW, OMP_ERROR_TRANSIENT,
    OpenSessionRecord, ProviderKeyState, RecoveryPath, Secret, SessionRowStatus, new_card_ids,
    new_turn_cutoff_id,
};
use tessik_hub::artifacts::ArtifactStore;
use tessik_hub::cutoffs::{
    FailedTurnCutoffInput, PRE_REQUEST_STOP_REASON, PreRequestCutoffInput, TurnCutoffError,
    TurnCutoffRecovery, TurnCutoffService, TurnRetryClock, TurnRetryControl, TurnRetryControlError,
};
use tessik_hub::effects::{UnavailableHostEffectExecutor, UnavailableHostEffectHandler};
use tessik_hub::logging::HubLogger;
use tessik_hub::publisher::EventPublisher;
use tessik_hub::runtime::{RuntimeState, RuntimeUnavailable, RuntimeUnavailableReason};
use tessik_hub::server::{self, ServeParams};
use tessik_hub::session_roles::SessionRoleRegistry;
use tessik_store::{
    AnswerCardInput, EventsQuery, OpenTurnCutoffInput, ProviderKeyStatusInput,
    ProviderKeyStatusOutcome, Store, StoreError,
};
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
        effect_executor: Arc::new(UnavailableHostEffectExecutor),
        runtime: RuntimeState::Unavailable(RuntimeUnavailable {
            reason: RuntimeUnavailableReason::HubExecutableUnavailable,
        }),
        keychain: Arc::new(tessik_core::MemoryKeychain::new()),
        provider_keys: Arc::new(tessik_hub::provider_keys::HttpsVerificationTransport::new()),
        session_roles: Arc::new(SessionRoleRegistry::new()),
        turn_retry_control: None,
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

    let cutoff_id = new_turn_cutoff_id();
    let card_ids = new_card_ids();
    let authoring = CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        session_id: Some(session_a.clone()),
        title: "DeepSeek is limiting requests".to_string(),
        body: "The provider paused new work for now. You can try the turn again, or use z.AI \
               for this role."
            .to_string(),
        actions: vec![CardActionAuthoring {
            id: "action_retry".to_string(),
            label: "Try again".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: Some(CardEffect::RetryTurn(CardEffectRetryTurn {
                cutoff_id: cutoff_id.clone(),
            })),
        }],
        evidence: None,
    };
    let cutoff = store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            OpenTurnCutoffInput {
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
                card_id: Some(card_ids.card_id.clone()),
                role: None,
                provider: None,
                created_at_ms: 1_700_000_000_000,
            },
            &CardAuthorScope::Host,
            &authoring,
            card_ids.clone(),
        )
        .expect("open cutoff with card");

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
                    "cardId": card_ids.card_id,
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
    assert_eq!(snapshot["cards"][0]["id"], json!(card_ids.card_id));
    assert_eq!(snapshot["cards"][0]["author"], json!("host"));
    assert_eq!(snapshot["cards"][0]["sessionId"], json!(session_a));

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
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["type"], json!("card_created"));
    assert_eq!(events[1]["type"], json!("turn_cutoff_opened"));
    assert_eq!(events[1]["payload"]["cutoffId"], json!(cutoff.cutoff.id));
    assert_eq!(events[1]["payload"]["kind"], json!("rate_limited"));
    assert_eq!(
        events[1]["payload"]["failedMessageId"],
        json!("msg-user-failed")
    );
    assert!(events[1]["payload"].get("errorMessage").is_none());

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
        provider: Provider::Deepseek,
        session_id: session_id.to_string(),
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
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
        role: ModelRole::Mind,
        session_id: session_id.to_string(),
        project_id: Some(entity(201)),
        task_id: None,
        drone_id: None,
        failed_message_id: Some("msg-pre-request".to_string()),
        provider,
        created_at_ms: 1_700_000_000_000,
    }
}

fn auth_missing_input(
    session_id: &str,
    role: ModelRole,
    provider: Provider,
) -> FailedTurnCutoffInput {
    let mut input = failed_input(session_id);
    input.role = role;
    input.provider = provider;
    input.key_state = ProviderKeyState {
        configured: false,
        keychain_unavailable: false,
        verification: ProviderVerification::Unverified,
    };
    input
}

fn auth_rejected_input(
    session_id: &str,
    role: ModelRole,
    provider: Provider,
) -> FailedTurnCutoffInput {
    let mut input = failed_input(session_id);
    input.role = role;
    input.provider = provider;
    input.error_status = Some(401);
    input.error_id = None;
    input.retryable = Some(false);
    input
}

fn model_roles_setting(store: &Store) -> Option<Value> {
    store
        .snapshot()
        .expect("snapshot")
        .settings
        .get("model_roles")
        .cloned()
}

fn drain_open_pair(receiver: &mut tokio::sync::broadcast::Receiver<tessik_contract::Event>) {
    let card = receiver.try_recv().expect("card event");
    assert_eq!(card.event_type, EVENT_CARD_CREATED);
    let opened = receiver.try_recv().expect("opened event");
    assert_eq!(opened.event_type, EVENT_TURN_CUTOFF_OPENED);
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

fn expected_action(id: &str, label: &str, default: Option<bool>, effect: CardEffect) -> CardAction {
    CardAction {
        id: id.to_string(),
        label: label.to_string(),
        default,
        danger: None,
        declines: None,
        effect: Some(effect),
    }
}

fn display_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Deepseek => "DeepSeek",
        Provider::Zai => "z.AI",
        Provider::LocalJev => "local JEV",
    }
}

fn other_provider(provider: Provider) -> Option<Provider> {
    match provider {
        Provider::Deepseek => Some(Provider::Zai),
        Provider::Zai => Some(Provider::Deepseek),
        Provider::LocalJev => None,
    }
}

fn expected_recovery_card(
    kind: CutoffKind,
    provider: Provider,
    role: ModelRole,
    other_provider_configured: bool,
    cutoff_id: &str,
) -> (String, String, Vec<CardAction>) {
    let provider_name = display_name(provider);
    let retry = || {
        CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: cutoff_id.to_string(),
        })
    };
    match kind {
        CutoffKind::AuthMissing => (
            format!("Add your {provider_name} key"),
            format!(
                "Tessik can't use {provider_name} because no API key is saved. Add one in \
                 Settings; the unfinished turn will run again once the key is verified."
            ),
            vec![expected_action(
                "action_open_settings",
                "Open Settings",
                Some(true),
                CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings { provider }),
            )],
        ),
        CutoffKind::AuthRejected => (
            format!("Your {provider_name} key was rejected"),
            format!(
                "{provider_name} did not accept the saved API key. Replace it in Settings; the \
                 unfinished turn will run again once the key is verified."
            ),
            vec![expected_action(
                "action_open_settings",
                "Replace key",
                Some(true),
                CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings { provider }),
            )],
        ),
        CutoffKind::RateLimited => {
            let other = other_provider(provider);
            let other_name = other.map(display_name).unwrap_or("another provider");
            let mut actions = vec![expected_action(
                "action_retry",
                "Try again",
                Some(true),
                retry(),
            )];
            if other_provider_configured && let Some(other) = other {
                actions.push(expected_action(
                    "action_use_other_provider",
                    &format!("Use {}", display_name(other)),
                    None,
                    CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
                        target_role: role,
                        provider: other,
                        cutoff_id: cutoff_id.to_string(),
                    }),
                ));
            }
            (
                format!("{provider_name} is limiting requests"),
                format!(
                    "The provider paused new work for now. You can try the turn again, or use \
                     {other_name} for this role."
                ),
                actions,
            )
        }
        CutoffKind::ContextOverflow => (
            "This conversation is too long to continue".to_string(),
            "Tessik could not fit the conversation into the model's context even after \
             compacting it. Start a new conversation for this Task; the Task and its records stay."
                .to_string(),
            vec![expected_action(
                "action_start_new_session",
                "Start new conversation",
                Some(true),
                CardEffect::StartNewSession(CardEffectStartNewSession {
                    cutoff_id: cutoff_id.to_string(),
                }),
            )],
        ),
        CutoffKind::NetworkTransient => (
            format!("Could not reach {provider_name}"),
            format!(
                "The connection to {provider_name} failed twice. Try the turn again when you're \
                 ready."
            ),
            vec![expected_action(
                "action_retry",
                "Try again",
                Some(true),
                retry(),
            )],
        ),
        CutoffKind::Unknown => (
            format!("{provider_name} could not finish this turn"),
            "The provider returned an error Tessik does not recognize. Try the turn again, or \
             check Activity for details."
                .to_string(),
            vec![expected_action(
                "action_retry",
                "Try again",
                Some(true),
                retry(),
            )],
        ),
    }
}

fn assert_recovery_card(
    store: &Store,
    cutoff: &tessik_contract::TurnCutoff,
    kind: CutoffKind,
    provider: Provider,
    role: ModelRole,
    other_provider_configured: bool,
    created_at_ms: i64,
) -> String {
    let card_id = cutoff.card_id.clone().expect("cutoff linked card id");
    let card = store
        .card_by_id(&card_id)
        .expect("card lookup")
        .expect("card row");
    assert_eq!(card.author, CardAuthor::Host);
    assert_eq!(card.project_id, cutoff.project_id);
    assert_eq!(card.task_id, cutoff.task_id);
    assert_eq!(card.drone_id, cutoff.drone_id);
    assert_eq!(card.session_id, Some(cutoff.session_id.clone()));
    assert_eq!(card.created_at_ms, created_at_ms);
    assert_eq!(card.updated_at_ms, created_at_ms);
    assert_eq!(card.status, tessik_contract::CardStatus::Open);
    let revision = store
        .card_revision(&card.id, &card.current_revision_id)
        .expect("revision lookup")
        .expect("revision row");
    let (title, body, actions) =
        expected_recovery_card(kind, provider, role, other_provider_configured, &cutoff.id);
    assert_eq!(card.title, title);
    assert_eq!(revision.body, body);
    assert_eq!(card.actions, actions);
    card_id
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
    let card_id = outcome
        .cutoff
        .card_id
        .clone()
        .expect("cutoff links emitted card");
    assert_eq!(outcome.committed_events.len(), 2);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_CARD_CREATED);
    assert_eq!(outcome.committed_events[0].seq, 1);
    assert_eq!(
        outcome.committed_events[1].event_type,
        EVENT_TURN_CUTOFF_OPENED
    );
    assert_eq!(outcome.committed_events[1].seq, 2);

    let published_card = subscriber.try_recv().expect("published card event");
    assert_eq!(published_card.event_type, EVENT_CARD_CREATED);
    assert_eq!(u64::from(published_card.seq), 1);
    assert_eq!(
        published_card.refs.card_id.as_deref(),
        Some(card_id.as_str())
    );
    assert_eq!(
        published_card.refs.session_id.as_deref(),
        Some(session_a.as_str())
    );
    let published = subscriber.try_recv().expect("published opened event");
    assert_eq!(published.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(u64::from(published.seq), 2);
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
    assert_eq!(published.refs.card_id.as_deref(), Some(card_id.as_str()));
    assert_eq!(
        published.payload.fields.get("cutoffId"),
        Some(&json!(outcome.cutoff.id))
    );
    assert_eq!(
        published.payload.fields.get("cardId"),
        Some(&json!(card_id))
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
    assert!(ACTIVITY_VISIBLE_EVENT_TYPES.contains(&published_card.event_type.as_str()));
    assert!(ACTIVITY_VISIBLE_EVENT_TYPES.contains(&published.event_type.as_str()));
    assert_no_publish(&mut subscriber);

    assert_recovery_card(
        &store,
        &outcome.cutoff,
        CutoffKind::RateLimited,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
    );

    assert_eq!(
        store.get_open_turn_cutoff(&session_a).expect("open lookup"),
        Some(outcome.cutoff.clone())
    );
    assert!(!store.session_is_paused(&session_b).expect("session b"));
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 2);
    assert_eq!(snapshot.cards.len(), 1);
    assert_eq!(snapshot.sessions.len(), 2);
    assert!(snapshot.sessions[0].paused);
    assert!(!snapshot.sessions[1].paused);
    assert_eq!(
        std::fs::read(&transcript_path).expect("read transcript"),
        transcript
    );
    assert_eq!(
        event_types(&store),
        vec![
            EVENT_CARD_CREATED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string()
        ]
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
    let card_event = subscriber.try_recv().expect("published card event");
    assert_eq!(card_event.event_type, EVENT_CARD_CREATED);
    let published = subscriber.try_recv().expect("published unknown event");
    assert_eq!(published.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(
        published.payload.fields.get("kind"),
        Some(&json!("unknown"))
    );
    assert_eq!(
        published.payload.fields.get("failedMessageId"),
        Some(&json!("msg-typed-user"))
    );
    assert!(!published.payload.fields.contains_key("errorMessage"));
    assert_recovery_card(
        &store,
        &outcome.cutoff,
        CutoffKind::Unknown,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
    );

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
    let card_event = subscriber.try_recv().expect("published card event");
    assert_eq!(card_event.event_type, EVENT_CARD_CREATED);
    let published = subscriber.try_recv().expect("published auth missing event");
    assert_eq!(published.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(
        published.payload.fields.get("kind"),
        Some(&json!("auth_missing"))
    );
    assert_recovery_card(
        &store,
        &outcome.cutoff,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
    );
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
    let first_card_event = subscriber.try_recv().expect("first card published");
    assert_eq!(first_card_event.event_type, EVENT_CARD_CREATED);
    let first_published = subscriber.try_recv().expect("first opened published");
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
        vec![
            EVENT_CARD_CREATED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string()
        ]
    );
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 2);
    assert_eq!(snapshot.cards.len(), 1, "no orphan Card on conflict");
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
            EVENT_CARD_CREATED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_CARD_CREATED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_TURN_CUTOFF_RESOLVED.to_string(),
            EVENT_TURN_CUTOFF_DISMISSED.to_string(),
        ]
    );
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 6);
    assert_eq!(snapshot.cards.len(), 2);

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
    let card_event = subscriber.try_recv().expect("published card event");
    assert_eq!(card_event.event_type, EVENT_CARD_CREATED);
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
    assert_eq!(
        published.refs.card_id,
        Some(outcome.cutoff.card_id.clone().expect("linked card"))
    );
    assert!(!published.payload.fields.contains_key("errorStatus"));
    assert!(!published.payload.fields.contains_key("errorId"));
    assert!(!published.payload.fields.contains_key("retryable"));
    assert!(store.session_is_paused(&session_missing).expect("paused"));
    assert_recovery_card(
        &store,
        &outcome.cutoff,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
    );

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
    let unavailable_card = subscriber
        .try_recv()
        .expect("published unavailable card event");
    assert_eq!(unavailable_card.event_type, EVENT_CARD_CREATED);
    let unavailable_opened = subscriber
        .try_recv()
        .expect("published unavailable opened event");
    assert_eq!(unavailable_opened.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_recovery_card(
        &store,
        &outcome.cutoff,
        CutoffKind::AuthMissing,
        Provider::Zai,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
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
    let card_event = subscriber.try_recv().expect("published card event");
    assert_eq!(card_event.event_type, EVENT_CARD_CREATED);
    let published = subscriber.try_recv().expect("published auth_rejected");
    assert_eq!(published.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(
        published.payload.fields.get("kind"),
        Some(&json!("auth_rejected"))
    );
    let serialized = serde_json::to_string(&published).expect("serialize event");
    assert!(!serialized.contains(secret.expose_secret()));
    assert!(store.session_is_paused(&session_rejected).expect("paused"));
    assert_recovery_card(
        &store,
        &outcome.cutoff,
        CutoffKind::AuthRejected,
        Provider::Zai,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
    );

    let snapshot = store.snapshot().expect("snapshot");
    let serialized_snapshot = serde_json::to_string(&(snapshot.settings, snapshot.sessions))
        .expect("serialize snapshot projection");
    assert!(!serialized_snapshot.contains(secret.expose_secret()));
    let card = store
        .card_by_id(
            outcome
                .cutoff
                .card_id
                .as_deref()
                .expect("cutoff linked card"),
        )
        .expect("card lookup")
        .expect("card row");
    let revision = store
        .card_revision(&card.id, &card.current_revision_id)
        .expect("revision lookup")
        .expect("revision row");
    let serialized_card =
        serde_json::to_string(&(card.title, card.actions, revision.body)).expect("serialize card");
    assert!(!serialized_card.contains(secret.expose_secret()));

    keychain.delete("zai").expect("delete zai key");
    let mut absent_input = pre_request_input(&session_absent, Provider::Zai);
    absent_input.created_at_ms = 1_700_000_000_100;
    let outcome = service
        .check_pre_request(absent_input)
        .await
        .expect("pre-request check")
        .expect("auth missing cutoff");
    assert_eq!(outcome.cutoff.kind, CutoffKind::AuthMissing);
    let card_event = subscriber.try_recv().expect("published card event");
    assert_eq!(card_event.event_type, EVENT_CARD_CREATED);
    let opened = subscriber.try_recv().expect("published auth_missing");
    assert_eq!(opened.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_recovery_card(
        &store,
        &outcome.cutoff,
        CutoffKind::AuthMissing,
        Provider::Zai,
        ModelRole::Mind,
        false,
        1_700_000_000_100,
    );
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
    assert_eq!(outcome.cutoff.card_id, None);
    assert!(store.snapshot().expect("snapshot").cards.is_empty());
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
    assert!(store.snapshot().expect("snapshot").cards.is_empty());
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
    assert_eq!(outcome.cutoff.card_id, None);
    assert!(store.snapshot().expect("snapshot").cards.is_empty());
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
    assert!(store.snapshot().expect("snapshot").cards.is_empty());
    assert_no_publish(&mut subscriber);

    let second = service
        .record_failed_turn(transient_input(&session))
        .await
        .expect("retry failure is handled without conflict")
        .expect("existing cutoff returned");
    assert_eq!(second.cutoff.id, cutoff_id);
    assert_eq!(second.cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(second.committed_events.len(), 1);
    assert_eq!(second.committed_events[0].event_type, EVENT_CARD_CREATED);
    let published_card = subscriber.try_recv().expect("card event published");
    assert_eq!(published_card.event_type, EVENT_CARD_CREATED);
    assert_eq!(published_card.refs.card_id, second.cutoff.card_id.clone());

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
    assert_eq!(open.card_id, second.cutoff.card_id);
    let card_id = assert_recovery_card(
        &store,
        &second.cutoff,
        CutoffKind::NetworkTransient,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
    );
    assert_eq!(second.cutoff.card_id.as_deref(), Some(card_id.as_str()));
    assert!(store.session_is_paused(&session).expect("stays paused"));
    assert_eq!(
        event_types(&store),
        vec![
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_CARD_CREATED.to_string(),
        ]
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
        vec![
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_CARD_CREATED.to_string(),
        ]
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
        let card_event = subscriber.try_recv().expect("card event published");
        assert_eq!(card_event.event_type, EVENT_CARD_CREATED);
        let event = subscriber.try_recv().expect("opened event published");
        assert_eq!(event.event_type, EVENT_TURN_CUTOFF_OPENED);
        assert_eq!(
            service.recovery_for(&outcome.cutoff.id),
            Some(TurnCutoffRecovery { kind, path })
        );
        assert_eq!(clock.waiter_count(), 0);
        assert_recovery_card(
            &store,
            &outcome.cutoff,
            kind,
            Provider::Deepseek,
            ModelRole::Mind,
            false,
            1_700_000_000_000,
        );
        opened.push((session, outcome.cutoff));
    }

    clock.advance_to(1_700_000_010_500);
    assert!(control.calls().is_empty(), "{:?}", control.calls());
    assert_no_publish(&mut subscriber);
    let mut expected_events = Vec::new();
    for _ in 0..4 {
        expected_events.push(EVENT_CARD_CREATED.to_string());
        expected_events.push(EVENT_TURN_CUTOFF_OPENED.to_string());
    }
    assert_eq!(event_types(&store), expected_events);
    for (session, cutoff) in opened {
        assert!(store.session_is_paused(&session).expect("paused"));
        let open = store
            .get_open_turn_cutoff(&session)
            .expect("open lookup")
            .expect("cutoff open");
        assert_eq!(open.id, cutoff.id);
        assert_eq!(open.card_id, cutoff.card_id);
        assert!(open.card_id.is_some());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_cutoff_kind_emits_exact_host_authored_recovery_card_and_typed_payloads() {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Trigger {
        Immediate,
        RetriedTransient,
        RetriedOverflow,
    }

    let cases = [
        (
            CutoffKind::AuthMissing,
            Provider::Deepseek,
            ModelRole::Mind,
            false,
            Trigger::Immediate,
        ),
        (
            CutoffKind::AuthRejected,
            Provider::Zai,
            ModelRole::Drone,
            false,
            Trigger::Immediate,
        ),
        (
            CutoffKind::RateLimited,
            Provider::Deepseek,
            ModelRole::SpecialCircumstances,
            true,
            Trigger::Immediate,
        ),
        (
            CutoffKind::ContextOverflow,
            Provider::Deepseek,
            ModelRole::Mind,
            false,
            Trigger::RetriedOverflow,
        ),
        (
            CutoffKind::NetworkTransient,
            Provider::Zai,
            ModelRole::Drone,
            false,
            Trigger::RetriedTransient,
        ),
        (
            CutoffKind::Unknown,
            Provider::Deepseek,
            ModelRole::Mind,
            false,
            Trigger::Immediate,
        ),
    ];

    for (index, (kind, provider, role, other_provider_configured, trigger)) in
        cases.into_iter().enumerate()
    {
        let label = kind.as_str();
        let (_directory, _home, store) = test_home();
        let session = entity(1700 + index as u128);
        open_session(
            &store,
            &session,
            &format!("session-{label}"),
            SessionKind::Mind,
            1_700_000_000_000,
        );
        let keychain = Arc::new(MemoryKeychain::new());
        keychain
            .store("zai", &Secret::new("sk-zai-other-provider-sentinel"))
            .expect("store zai key");
        let publisher = EventPublisher::new(32);
        let mut subscriber = publisher.subscribe();
        let clock = ManualClock::new(1_700_000_000_500);
        let control = FakeControl::new(store.clone());
        let service = TurnCutoffService::new(
            store.clone(),
            publisher,
            Some(Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>),
        )
        .with_retry_clock(clock.clone())
        .with_retry_control(control.clone());

        let mut input = match kind {
            CutoffKind::NetworkTransient => transient_input(&session),
            CutoffKind::ContextOverflow => context_overflow_input(&session),
            _ => failed_input(&session),
        };
        input.provider = provider;
        input.role = role;
        match kind {
            CutoffKind::AuthMissing => {
                input.key_state = ProviderKeyState {
                    configured: false,
                    keychain_unavailable: false,
                    verification: ProviderVerification::Unverified,
                };
                input.error_status = None;
                input.error_id = None;
                input.retryable = None;
            }
            CutoffKind::AuthRejected => {
                input.error_status = Some(401);
                input.error_id = None;
                input.retryable = Some(false);
            }
            CutoffKind::Unknown => {
                input.error_status = None;
                input.error_id = None;
                input.retryable = None;
            }
            _ => {}
        }

        let outcome = match trigger {
            Trigger::Immediate => service
                .record_failed_turn(input)
                .await
                .expect("record failed turn")
                .expect("cutoff opened"),
            Trigger::RetriedTransient => {
                let first = service
                    .record_failed_turn(input.clone())
                    .await
                    .expect("record first transient")
                    .expect("first cutoff opened");
                assert_eq!(first.cutoff.card_id, None, "{label}");
                let second = service
                    .record_failed_turn(input)
                    .await
                    .expect("record retry failure")
                    .expect("existing cutoff returned");
                assert_eq!(second.cutoff.id, first.cutoff.id, "{label}");
                second
            }
            Trigger::RetriedOverflow => {
                let first = service
                    .record_failed_turn(input.clone())
                    .await
                    .expect("record first overflow")
                    .expect("first cutoff opened");
                assert_eq!(first.cutoff.card_id, None, "{label}");
                let second = service
                    .record_failed_turn(input)
                    .await
                    .expect("record retry failure")
                    .expect("existing cutoff returned");
                assert_eq!(second.cutoff.id, first.cutoff.id, "{label}");
                second
            }
        };

        assert_eq!(outcome.cutoff.kind, kind, "{label}");
        assert_eq!(outcome.cutoff.project_id, Some(entity(101)), "{label}");
        assert_eq!(outcome.cutoff.task_id, Some(entity(102)), "{label}");
        assert_eq!(outcome.cutoff.drone_id, Some(entity(103)), "{label}");
        let card_id = assert_recovery_card(
            &store,
            &outcome.cutoff,
            kind,
            provider,
            role,
            other_provider_configured,
            1_700_000_000_000,
        );
        assert_eq!(
            outcome.cutoff.card_id.as_deref(),
            Some(card_id.as_str()),
            "{label}"
        );
        let open = store
            .get_open_turn_cutoff(&session)
            .expect("open lookup")
            .expect("cutoff open");
        assert_eq!(open.id, outcome.cutoff.id, "{label}");
        assert_eq!(open.card_id.as_deref(), Some(card_id.as_str()), "{label}");

        let stored_card = store
            .card_by_id(&card_id)
            .expect("card lookup")
            .expect("card row");
        let serialized_actions =
            serde_json::to_value(&stored_card.actions).expect("serialize actions");
        let actions = serialized_actions.as_array().expect("actions array");
        let provider_wire = match provider {
            Provider::Deepseek => "deepseek",
            Provider::Zai => "zai",
            Provider::LocalJev => "local_jev",
        };
        match kind {
            CutoffKind::AuthMissing | CutoffKind::AuthRejected => {
                assert_eq!(
                    actions[0]["effect"]["type"],
                    json!("open_provider_settings"),
                    "{label}"
                );
                assert_eq!(
                    actions[0]["effect"]["content"]["provider"],
                    json!(provider_wire),
                    "{label}"
                );
            }
            CutoffKind::RateLimited => {
                assert_eq!(actions[0]["effect"]["type"], json!("retry_turn"), "{label}");
                assert_eq!(
                    actions[0]["effect"]["content"]["cutoffId"],
                    json!(outcome.cutoff.id),
                    "{label}"
                );
                assert_eq!(
                    actions[1]["effect"]["type"],
                    json!("use_other_provider"),
                    "{label}"
                );
                assert_eq!(
                    actions[1]["effect"]["content"]["provider"],
                    json!("zai"),
                    "{label}"
                );
                assert_eq!(
                    actions[1]["effect"]["content"]["targetRole"],
                    json!("special_circumstances"),
                    "{label}"
                );
                assert_eq!(
                    actions[1]["effect"]["content"]["cutoffId"],
                    json!(outcome.cutoff.id),
                    "{label}"
                );
            }
            CutoffKind::ContextOverflow => {
                assert_eq!(
                    actions[0]["effect"]["type"],
                    json!("start_new_session"),
                    "{label}"
                );
                assert_eq!(
                    actions[0]["effect"]["content"]["cutoffId"],
                    json!(outcome.cutoff.id),
                    "{label}"
                );
            }
            CutoffKind::NetworkTransient | CutoffKind::Unknown => {
                assert_eq!(actions[0]["effect"]["type"], json!("retry_turn"), "{label}");
                assert_eq!(
                    actions[0]["effect"]["content"]["cutoffId"],
                    json!(outcome.cutoff.id),
                    "{label}"
                );
            }
        }

        let events = store
            .events(&EventsQuery {
                limit: 100,
                ..EventsQuery::default()
            })
            .expect("events");
        assert_eq!(events.len(), 2, "{label}");
        let card_created = events
            .iter()
            .find(|event| event.event_type == EVENT_CARD_CREATED)
            .expect("card_created event");
        let opened = events
            .iter()
            .find(|event| event.event_type == EVENT_TURN_CUTOFF_OPENED)
            .expect("turn_cutoff_opened event");
        assert_eq!(
            card_created.refs.card_id.as_deref(),
            Some(card_id.as_str()),
            "{label}"
        );
        assert_eq!(
            card_created.refs.session_id.as_deref(),
            Some(session.as_str()),
            "{label}"
        );
        if trigger == Trigger::Immediate {
            assert_eq!(events[0].event_type, EVENT_CARD_CREATED, "{label}");
            assert_eq!(events[1].event_type, EVENT_TURN_CUTOFF_OPENED, "{label}");
            assert_eq!(
                opened.refs.card_id.as_deref(),
                Some(card_id.as_str()),
                "{label}"
            );
            assert_eq!(
                opened.payload.fields.get("cardId"),
                Some(&json!(card_id)),
                "{label}"
            );
        } else {
            assert_eq!(events[0].event_type, EVENT_TURN_CUTOFF_OPENED, "{label}");
            assert_eq!(events[1].event_type, EVENT_CARD_CREATED, "{label}");
            assert_eq!(opened.refs.card_id, None, "{label}");
        }
        let mut published = Vec::new();
        while let Ok(event) = subscriber.try_recv() {
            published.push(event);
        }
        assert!(
            published.iter().any(|event| {
                event.event_type == EVENT_CARD_CREATED
                    && event.refs.card_id.as_deref() == Some(card_id.as_str())
            }),
            "{label}: card_created must be published"
        );
        assert!(
            published
                .iter()
                .any(|event| event.event_type == EVENT_TURN_CUTOFF_OPENED),
            "{label}: turn_cutoff_opened must be published"
        );
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.seq, 2, "{label}");
        assert_eq!(snapshot.cards.len(), 1, "{label}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rate_limited_secondary_action_follows_other_chat_provider_key_presence() {
    #[derive(Debug)]
    enum KeychainKind {
        OtherConfigured,
        MissingOther,
        Unavailable,
    }

    let cases = [
        (
            Provider::Deepseek,
            ModelRole::Mind,
            KeychainKind::OtherConfigured,
            true,
        ),
        (
            Provider::Zai,
            ModelRole::Drone,
            KeychainKind::OtherConfigured,
            true,
        ),
        (
            Provider::Deepseek,
            ModelRole::Mind,
            KeychainKind::MissingOther,
            false,
        ),
        (
            Provider::Deepseek,
            ModelRole::Mind,
            KeychainKind::Unavailable,
            false,
        ),
    ];

    for (index, (provider, role, keychain_kind, expected_other)) in cases.into_iter().enumerate() {
        let label = format!("{provider:?}-{keychain_kind:?}-{index}");
        let (_directory, _home, store) = test_home();
        let session = entity(1800 + index as u128);
        open_session(
            &store,
            &session,
            &format!("rate-session-{index}"),
            SessionKind::Mind,
            1_700_000_000_000,
        );
        let keychain: Option<Arc<dyn Keychain + Send + Sync>> = match keychain_kind {
            KeychainKind::OtherConfigured => {
                let keychain = Arc::new(MemoryKeychain::new());
                let other_account = match provider {
                    Provider::Deepseek => "zai",
                    Provider::Zai => "deepseek",
                    Provider::LocalJev => "deepseek",
                };
                keychain
                    .store(other_account, &Secret::new("sk-other-provider-sentinel"))
                    .expect("store other key");
                Some(keychain as Arc<dyn Keychain + Send + Sync>)
            }
            KeychainKind::MissingOther => {
                let keychain = Arc::new(MemoryKeychain::new());
                // The selected provider's own key must not count as the other provider.
                let own_account = match provider {
                    Provider::Deepseek => "deepseek",
                    Provider::Zai => "zai",
                    Provider::LocalJev => "local_jev",
                };
                keychain
                    .store(own_account, &Secret::new("sk-own-provider-sentinel"))
                    .expect("store own key");
                Some(keychain as Arc<dyn Keychain + Send + Sync>)
            }
            KeychainKind::Unavailable => {
                Some(Arc::new(UnavailableKeychain) as Arc<dyn Keychain + Send + Sync>)
            }
        };
        let publisher = EventPublisher::new(16);
        let service = TurnCutoffService::new(store.clone(), publisher, keychain);
        let mut input = failed_input(&session);
        input.provider = provider;
        input.role = role;
        let outcome = service
            .record_failed_turn(input)
            .await
            .expect("record rate limited")
            .expect("cutoff opened");
        assert_eq!(outcome.cutoff.kind, CutoffKind::RateLimited, "{label}");
        let card_id = assert_recovery_card(
            &store,
            &outcome.cutoff,
            CutoffKind::RateLimited,
            provider,
            role,
            expected_other,
            1_700_000_000_000,
        );
        let card = store
            .card_by_id(&card_id)
            .expect("card lookup")
            .expect("card row");
        assert_eq!(
            card.actions.len(),
            if expected_other { 2 } else { 1 },
            "{label}"
        );
        assert_eq!(card.actions[0].label, "Try again", "{label}");
        if expected_other {
            let other_display = match provider {
                Provider::Deepseek => "Use z.AI",
                Provider::Zai => "Use DeepSeek",
                Provider::LocalJev => "unexpected",
            };
            assert_eq!(card.actions[1].label, other_display, "{label}");
        }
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
    assert_eq!(outcome.cutoff.card_id, None);
    assert_eq!(
        control.calls(),
        vec![format!("compact:{session}"), format!("retry:{session}")]
    );

    let opened = subscriber.try_recv().expect("opened event published");
    assert_eq!(opened.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_no_publish(&mut subscriber);
    assert!(store.snapshot().expect("snapshot").cards.is_empty());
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
    assert_eq!(first.cutoff.card_id, None);
    let first_event = subscriber.try_recv().expect("first opened");
    assert_eq!(first_event.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(control.calls().len(), 2);
    let retried_overflow = service
        .record_failed_turn(context_overflow_input(&retry_fails_overflow))
        .await
        .expect("overflow retry failure handled without conflict")
        .expect("existing cutoff returned");
    assert_eq!(retried_overflow.cutoff.id, first.cutoff.id);
    assert_eq!(retried_overflow.committed_events.len(), 1);
    assert_eq!(
        retried_overflow.committed_events[0].event_type,
        EVENT_CARD_CREATED
    );
    let retried_overflow_card = subscriber.try_recv().expect("overflow card published");
    assert_eq!(retried_overflow_card.event_type, EVENT_CARD_CREATED);
    assert_eq!(control.calls().len(), 2);
    assert_eq!(
        service.recovery_for(&first.cutoff.id),
        Some(TurnCutoffRecovery {
            kind: CutoffKind::ContextOverflow,
            path: RecoveryPath::StartNewSession,
        })
    );
    assert_recovery_card(
        &store,
        &retried_overflow.cutoff,
        CutoffKind::ContextOverflow,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
    );

    let second = service
        .record_failed_turn(context_overflow_input(&retry_fails_rate))
        .await
        .expect("record second overflow")
        .expect("cutoff opened");
    assert_eq!(second.cutoff.card_id, None);
    let second_event = subscriber.try_recv().expect("second opened");
    assert_eq!(second_event.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(control.calls().len(), 4);
    let rate_failure = failed_input(&retry_fails_rate);
    let retried_rate = service
        .record_failed_turn(rate_failure)
        .await
        .expect("rate-limit retry failure handled without conflict")
        .expect("existing cutoff returned");
    assert_eq!(retried_rate.cutoff.id, second.cutoff.id);
    assert_eq!(retried_rate.committed_events.len(), 1);
    assert_eq!(
        retried_rate.committed_events[0].event_type,
        EVENT_CARD_CREATED
    );
    let retried_rate_card = subscriber.try_recv().expect("rate card published");
    assert_eq!(retried_rate_card.event_type, EVENT_CARD_CREATED);
    assert_eq!(control.calls().len(), 4);
    assert_eq!(
        service.recovery_for(&second.cutoff.id),
        Some(TurnCutoffRecovery {
            kind: CutoffKind::RateLimited,
            path: RecoveryPath::RetryTurn,
        })
    );
    assert_recovery_card(
        &store,
        &retried_rate.cutoff,
        CutoffKind::RateLimited,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
    );

    control.script_compact(Err(TurnRetryControlError::Unavailable));
    let third = service
        .record_failed_turn(context_overflow_input(&compact_fails))
        .await
        .expect("record compact-fail overflow")
        .expect("cutoff opened");
    let third_event = subscriber.try_recv().expect("third opened");
    assert_eq!(third_event.event_type, EVENT_TURN_CUTOFF_OPENED);
    let third_card = subscriber.try_recv().expect("third card published");
    assert_eq!(third_card.event_type, EVENT_CARD_CREATED);
    assert_eq!(third.cutoff.card_id, third_card.refs.card_id);
    assert_eq!(third.committed_events.len(), 2);
    assert_eq!(
        third.committed_events[0].event_type,
        EVENT_TURN_CUTOFF_OPENED
    );
    assert_eq!(third.committed_events[1].event_type, EVENT_CARD_CREATED);
    assert_eq!(
        service.recovery_for(&third.cutoff.id),
        Some(TurnCutoffRecovery {
            kind: CutoffKind::ContextOverflow,
            path: RecoveryPath::StartNewSession,
        })
    );
    assert_recovery_card(
        &store,
        &store
            .get_open_turn_cutoff(&compact_fails)
            .expect("open lookup")
            .expect("cutoff open"),
        CutoffKind::ContextOverflow,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
    );

    control.script_retry(Err(TurnRetryControlError::CommandFailed));
    let fourth = service
        .record_failed_turn(context_overflow_input(&retry_command_fails))
        .await
        .expect("record retry-command-fail overflow")
        .expect("cutoff opened");
    let fourth_event = subscriber.try_recv().expect("fourth opened");
    assert_eq!(fourth_event.event_type, EVENT_TURN_CUTOFF_OPENED);
    let fourth_card = subscriber.try_recv().expect("fourth card published");
    assert_eq!(fourth_card.event_type, EVENT_CARD_CREATED);
    assert_eq!(fourth.cutoff.card_id, fourth_card.refs.card_id);
    assert_eq!(fourth.committed_events.len(), 2);
    assert_eq!(
        fourth.committed_events[0].event_type,
        EVENT_TURN_CUTOFF_OPENED
    );
    assert_eq!(fourth.committed_events[1].event_type, EVENT_CARD_CREATED);
    assert_eq!(
        service.recovery_for(&fourth.cutoff.id),
        Some(TurnCutoffRecovery {
            kind: CutoffKind::ContextOverflow,
            path: RecoveryPath::StartNewSession,
        })
    );
    assert_recovery_card(
        &store,
        &store
            .get_open_turn_cutoff(&retry_command_fails)
            .expect("open lookup")
            .expect("cutoff open"),
        CutoffKind::ContextOverflow,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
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
        assert!(open.card_id.is_some());
        assert!(store.session_is_paused(&session).expect("paused"));
    }
    let mut expected_events = Vec::new();
    for _ in 0..4 {
        expected_events.push(EVENT_TURN_CUTOFF_OPENED.to_string());
        expected_events.push(EVENT_CARD_CREATED.to_string());
    }
    assert_eq!(event_types(&store), expected_events);
    assert_no_publish(&mut subscriber);
    assert_eq!(store.snapshot().expect("snapshot").cards.len(), 4);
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
    assert_eq!(open.card_id, None);
    assert!(store.snapshot().expect("snapshot").cards.is_empty());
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
    let card_event = with_timeout(subscriber.recv(), "transient error card published")
        .await
        .expect("card event broadcast");
    assert_eq!(card_event.event_type, EVENT_CARD_CREATED);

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
    assert_eq!(open.card_id, card_event.refs.card_id);
    assert!(open.card_id.is_some());
    assert!(store.session_is_paused(&session).expect("stays paused"));
    assert_recovery_card(
        &store,
        &open,
        CutoffKind::NetworkTransient,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        1_700_000_000_000,
    );
    assert_eq!(
        event_types(&store),
        vec![
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_CARD_CREATED.to_string(),
        ]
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
        vec![
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_CARD_CREATED.to_string(),
        ]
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
        let stopped = service
            .record_failed_turn(failed)
            .await
            .expect("retry failure handled without conflict")
            .expect("existing cutoff returned");
        assert_eq!(stopped.cutoff.id, cutoff_id, "scenario {label}");
        assert_eq!(stopped.committed_events.len(), 1, "scenario {label}");
        assert_eq!(
            stopped.committed_events[0].event_type, EVENT_CARD_CREATED,
            "scenario {label}"
        );
        let published_card = subscriber.try_recv().expect("card event published");
        assert_eq!(
            published_card.event_type, EVENT_CARD_CREATED,
            "scenario {label}"
        );
        assert_eq!(
            service.recovery_for(&cutoff_id),
            Some(TurnCutoffRecovery {
                kind: expected_kind,
                path: expected_path,
            }),
            "scenario {label}"
        );
        assert_recovery_card(
            &store,
            &stopped.cutoff,
            expected_kind,
            Provider::Deepseek,
            ModelRole::Mind,
            false,
            1_700_000_000_000,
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
            vec![
                EVENT_TURN_CUTOFF_OPENED.to_string(),
                EVENT_CARD_CREATED.to_string()
            ],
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

#[tokio::test(flavor = "current_thread")]
async fn overflow_retry_failure_emits_final_kind_card_against_existing_cutoff() {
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
        let session = entity(1900);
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

        let first = service
            .record_failed_turn(context_overflow_input(&session))
            .await
            .expect("record first overflow")
            .expect("cutoff opened");
        assert_eq!(first.cutoff.card_id, None, "scenario {label}");
        let opened = subscriber.try_recv().expect("opened event published");
        assert_eq!(opened.event_type, EVENT_TURN_CUTOFF_OPENED);
        assert_eq!(
            control.calls(),
            vec![format!("compact:{session}"), format!("retry:{session}")],
            "scenario {label}"
        );
        assert_eq!(clock.waiter_count(), 0, "scenario {label}");

        let mut failed = failed_input(&session);
        failed.stop_reason = "error".to_string();
        failed.error_status = error_status;
        failed.error_id = error_id;
        failed.retryable = retryable;
        let stopped = service
            .record_failed_turn(failed)
            .await
            .expect("overflow retry failure handled without conflict")
            .expect("existing cutoff returned");
        assert_eq!(stopped.cutoff.id, first.cutoff.id, "scenario {label}");
        assert_eq!(stopped.committed_events.len(), 1, "scenario {label}");
        assert_eq!(
            stopped.committed_events[0].event_type, EVENT_CARD_CREATED,
            "scenario {label}"
        );
        let published_card = subscriber.try_recv().expect("card event published");
        assert_eq!(
            published_card.event_type, EVENT_CARD_CREATED,
            "scenario {label}"
        );
        assert_eq!(
            service.recovery_for(&first.cutoff.id),
            Some(TurnCutoffRecovery {
                kind: expected_kind,
                path: expected_path,
            }),
            "scenario {label}"
        );
        assert_recovery_card(
            &store,
            &stopped.cutoff,
            expected_kind,
            Provider::Deepseek,
            ModelRole::Mind,
            false,
            1_700_000_000_000,
        );
        let stored_open = store
            .get_open_turn_cutoff(&session)
            .expect("open lookup")
            .expect("cutoff stays open");
        assert_eq!(stored_open.id, first.cutoff.id, "scenario {label}");
        assert_eq!(
            stored_open.card_id, stopped.cutoff.card_id,
            "scenario {label}"
        );
        assert_eq!(
            control.calls(),
            vec![format!("compact:{session}"), format!("retry:{session}")],
            "scenario {label}"
        );
        assert_eq!(
            event_types(&store),
            vec![
                EVENT_TURN_CUTOFF_OPENED.to_string(),
                EVENT_CARD_CREATED.to_string()
            ],
            "scenario {label}"
        );
        assert_no_publish(&mut subscriber);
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_recovery_resolves_matching_auth_cutoffs_before_one_retry_each() {
    let (_directory, _home, store) = test_home();
    let session_missing = entity(300);
    let session_rejected = entity(301);
    let session_zai = entity(302);
    let session_contextless = entity(303);
    for (session, dir, created_at_ms) in [
        (&session_missing, "session-a", 1_700_000_000_000),
        (&session_rejected, "session-b", 1_700_000_000_100),
        (&session_zai, "session-c", 1_700_000_000_200),
        (&session_contextless, "session-d", 1_700_000_000_300),
    ] {
        open_session(&store, session, dir, SessionKind::Mind, created_at_ms);
    }

    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let control = FakeControl::new(store.clone());
    let service =
        TurnCutoffService::new(store.clone(), publisher, None).with_retry_control(control.clone());

    let mut missing_input =
        auth_missing_input(&session_missing, ModelRole::Mind, Provider::Deepseek);
    missing_input.created_at_ms = 1_700_000_000_000;
    let missing = service
        .record_failed_turn(missing_input)
        .await
        .expect("record missing")
        .expect("auth_missing cutoff");
    assert_eq!(missing.cutoff.kind, CutoffKind::AuthMissing);
    drain_open_pair(&mut subscriber);

    let mut rejected_input =
        auth_rejected_input(&session_rejected, ModelRole::Mind, Provider::Deepseek);
    rejected_input.created_at_ms = 1_700_000_000_100;
    let rejected = service
        .record_failed_turn(rejected_input)
        .await
        .expect("record rejected")
        .expect("auth_rejected cutoff");
    assert_eq!(rejected.cutoff.kind, CutoffKind::AuthRejected);
    drain_open_pair(&mut subscriber);

    let mut zai_input =
        auth_missing_input(&session_zai, ModelRole::SpecialCircumstances, Provider::Zai);
    zai_input.created_at_ms = 1_700_000_000_200;
    let zai = service
        .record_failed_turn(zai_input)
        .await
        .expect("record zai")
        .expect("zai cutoff");
    assert_eq!(zai.cutoff.kind, CutoffKind::AuthMissing);
    drain_open_pair(&mut subscriber);

    let contextless = store
        .open_turn_cutoff(OpenTurnCutoffInput {
            session_id: session_contextless.clone(),
            project_id: None,
            task_id: None,
            drone_id: None,
            kind: CutoffKind::AuthMissing,
            stop_reason: "error".to_string(),
            error_status: None,
            error_id: None,
            retryable: None,
            failed_message_id: None,
            card_id: None,
            role: None,
            provider: None,
            created_at_ms: 1_700_000_000_300,
        })
        .expect("open contextless cutoff");
    assert_no_publish(&mut subscriber);

    service
        .recover_after_provider_key_verification(
            Provider::Deepseek,
            ProviderVerification::Verified,
            1_700_000_010_000,
        )
        .await
        .expect("verified recovery");

    assert_eq!(
        control.calls(),
        vec![
            format!("retry:{session_missing}"),
            format!("retry:{session_rejected}"),
        ]
    );
    let observations = control.observations();
    assert_eq!(observations.len(), 2);
    for (index, (observation, expected_session)) in observations
        .iter()
        .zip([&session_missing, &session_rejected])
        .enumerate()
    {
        assert_eq!(observation.call, format!("retry:{expected_session}"));
        assert!(
            !observation.open_cutoff_present,
            "cutoff resolved before retry"
        );
        let resolved_count = observation
            .event_types
            .iter()
            .filter(|event| *event == EVENT_TURN_CUTOFF_RESOLVED)
            .count();
        assert_eq!(resolved_count, index + 1);
    }

    for (cutoff_id, expected_session) in [
        (&missing.cutoff.id, &session_missing),
        (&rejected.cutoff.id, &session_rejected),
    ] {
        let cutoff = store
            .get_turn_cutoff(cutoff_id)
            .expect("lookup")
            .expect("cutoff row");
        assert_eq!(cutoff.session_id, *expected_session);
        assert_eq!(cutoff.status, TurnCutoffStatus::Resolved);
        assert_eq!(
            cutoff.resolved_at.as_deref(),
            Some("2023-11-14T22:13:30.000Z")
        );
    }
    let zai_open = store
        .get_open_turn_cutoff(&session_zai)
        .expect("zai lookup")
        .expect("zai untouched");
    assert_eq!(zai_open.id, zai.cutoff.id);
    assert_eq!(zai_open.kind, CutoffKind::AuthMissing);
    let contextless_open = store
        .get_open_turn_cutoff(&session_contextless)
        .expect("contextless lookup")
        .expect("contextless untouched");
    assert_eq!(contextless_open.id, contextless.cutoff.id);
    assert_eq!(contextless_open.kind, CutoffKind::AuthMissing);

    let first = subscriber.try_recv().expect("published missing resolved");
    assert_eq!(first.event_type, EVENT_TURN_CUTOFF_RESOLVED);
    assert_eq!(
        first.payload.fields.get("cutoffId"),
        Some(&json!(missing.cutoff.id))
    );
    let second = subscriber.try_recv().expect("published rejected resolved");
    assert_eq!(second.event_type, EVENT_TURN_CUTOFF_RESOLVED);
    assert_eq!(
        second.payload.fields.get("cutoffId"),
        Some(&json!(rejected.cutoff.id))
    );
    assert_no_publish(&mut subscriber);

    let events = event_types(&store);
    assert_eq!(
        events
            .iter()
            .filter(|event| *event == EVENT_TURN_CUTOFF_RESOLVED)
            .count(),
        2
    );
    assert_eq!(
        events[events.len() - 2..],
        [
            EVENT_TURN_CUTOFF_RESOLVED.to_string(),
            EVENT_TURN_CUTOFF_RESOLVED.to_string()
        ]
    );
    assert_eq!(model_roles_setting(&store), None);

    let seq_before_repeat = store.snapshot().expect("snapshot").seq;
    service
        .recover_after_provider_key_verification(
            Provider::Deepseek,
            ProviderVerification::Verified,
            1_700_000_020_000,
        )
        .await
        .expect("no matching open cutoff is a no-op");
    assert_eq!(control.calls().len(), 2);
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before_repeat);
    assert_no_publish(&mut subscriber);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_recovery_respects_current_model_role_provider_resolution() {
    let (_directory, _home, store) = test_home();
    let session_default = entity(310);
    let session_repinned = entity(311);
    open_session(
        &store,
        &session_default,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_repinned,
        "session-b",
        SessionKind::Mind,
        1_700_000_000_100,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let control = FakeControl::new(store.clone());
    let service =
        TurnCutoffService::new(store.clone(), publisher, None).with_retry_control(control.clone());

    let mut default_input =
        auth_missing_input(&session_default, ModelRole::Mind, Provider::Deepseek);
    default_input.created_at_ms = 1_700_000_000_000;
    let default_cutoff = service
        .record_failed_turn(default_input)
        .await
        .expect("record default")
        .expect("default cutoff");
    drain_open_pair(&mut subscriber);

    let override_json =
        r#"{"mind":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}"#;
    store
        .set_setting("model_roles", override_json, 1_700_000_000_050)
        .expect("set model roles");
    let expected_override: Value = serde_json::from_str(override_json).expect("override json");

    let mut repinned_input = auth_missing_input(&session_repinned, ModelRole::Mind, Provider::Zai);
    repinned_input.created_at_ms = 1_700_000_000_100;
    let repinned_cutoff = service
        .record_failed_turn(repinned_input)
        .await
        .expect("record repinned")
        .expect("repinned cutoff");
    drain_open_pair(&mut subscriber);

    service
        .recover_after_provider_key_verification(
            Provider::Deepseek,
            ProviderVerification::Verified,
            1_700_000_010_000,
        )
        .await
        .expect("deepseek recovery");
    assert!(
        control.calls().is_empty(),
        "deepseek must not match when mind resolves to zai"
    );
    for cutoff_id in [&default_cutoff.cutoff.id, &repinned_cutoff.cutoff.id] {
        let cutoff = store
            .get_turn_cutoff(cutoff_id)
            .expect("lookup")
            .expect("cutoff row");
        assert_eq!(cutoff.status, TurnCutoffStatus::Open);
    }
    assert_no_publish(&mut subscriber);

    service
        .recover_after_provider_key_verification(
            Provider::Zai,
            ProviderVerification::Verified,
            1_700_000_010_500,
        )
        .await
        .expect("zai recovery");
    assert_eq!(control.calls(), vec![format!("retry:{session_repinned}")]);
    let repinned_after = store
        .get_turn_cutoff(&repinned_cutoff.cutoff.id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(repinned_after.status, TurnCutoffStatus::Resolved);
    let default_after = store
        .get_turn_cutoff(&default_cutoff.cutoff.id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(default_after.status, TurnCutoffStatus::Open);
    assert_eq!(
        model_roles_setting(&store).as_ref(),
        Some(&expected_override)
    );
    let published = subscriber.try_recv().expect("published repinned resolved");
    assert_eq!(published.event_type, EVENT_TURN_CUTOFF_RESOLVED);
    assert_no_publish(&mut subscriber);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_recovery_surfaces_retry_error_after_resolving_all_matching_cutoffs() {
    let (_directory, _home, store) = test_home();
    let session_a = entity(320);
    let session_b = entity(321);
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
        SessionKind::Mind,
        1_700_000_000_100,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let control = FakeControl::new(store.clone());
    control.script_retry(Err(TurnRetryControlError::CommandFailed));
    let service =
        TurnCutoffService::new(store.clone(), publisher, None).with_retry_control(control.clone());

    let mut a_input = auth_missing_input(&session_a, ModelRole::Mind, Provider::Deepseek);
    a_input.created_at_ms = 1_700_000_000_000;
    let a = service
        .record_failed_turn(a_input)
        .await
        .expect("record a")
        .expect("a cutoff");
    drain_open_pair(&mut subscriber);
    let mut b_input = auth_rejected_input(&session_b, ModelRole::Mind, Provider::Deepseek);
    b_input.created_at_ms = 1_700_000_000_100;
    let b = service
        .record_failed_turn(b_input)
        .await
        .expect("record b")
        .expect("b cutoff");
    drain_open_pair(&mut subscriber);

    let error = service
        .recover_after_provider_key_verification(
            Provider::Deepseek,
            ProviderVerification::Verified,
            1_700_000_010_000,
        )
        .await
        .expect_err("retry error surfaced");
    assert!(
        matches!(
            error,
            TurnCutoffError::RetryControl(TurnRetryControlError::CommandFailed)
        ),
        "unexpected: {error:?}"
    );
    assert_eq!(
        control.calls(),
        vec![format!("retry:{session_a}"), format!("retry:{session_b}")]
    );
    for cutoff_id in [&a.cutoff.id, &b.cutoff.id] {
        let cutoff = store
            .get_turn_cutoff(cutoff_id)
            .expect("lookup")
            .expect("cutoff row");
        assert_eq!(cutoff.status, TurnCutoffStatus::Resolved);
    }
    let observations = control.observations();
    assert_eq!(observations.len(), 2);
    assert!(
        observations
            .iter()
            .all(|observation| !observation.open_cutoff_present)
    );
    let first = subscriber.try_recv().expect("published a resolved");
    assert_eq!(first.event_type, EVENT_TURN_CUTOFF_RESOLVED);
    let second = subscriber.try_recv().expect("published b resolved");
    assert_eq!(second.event_type, EVENT_TURN_CUTOFF_RESOLVED);
    assert_no_publish(&mut subscriber);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_recovery_revises_open_card_without_retry_and_without_changing_model_roles() {
    let (_directory, _home, store) = test_home();
    let session = entity(330);
    open_session(
        &store,
        &session,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let control = FakeControl::new(store.clone());
    let service =
        TurnCutoffService::new(store.clone(), publisher, None).with_retry_control(control.clone());

    let mut missing_input = auth_missing_input(&session, ModelRole::Mind, Provider::Deepseek);
    missing_input.created_at_ms = 1_700_000_000_000;
    let opened = service
        .record_failed_turn(missing_input)
        .await
        .expect("record")
        .expect("auth_missing cutoff");
    assert_eq!(opened.cutoff.kind, CutoffKind::AuthMissing);
    drain_open_pair(&mut subscriber);
    let card_id = opened.cutoff.card_id.clone().expect("linked card");
    let original_card = store
        .card_by_id(&card_id)
        .expect("lookup")
        .expect("card row");
    let original_revision_id = original_card.current_revision_id.clone();

    let override_json =
        r#"{"drone":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}"#;
    store
        .set_setting("model_roles", override_json, 1_700_000_000_050)
        .expect("set model roles");
    let expected_override: Value = serde_json::from_str(override_json).expect("override json");

    let rejected_at_ms = 1_700_000_010_000;
    service
        .recover_after_provider_key_verification(
            Provider::Deepseek,
            ProviderVerification::Rejected,
            rejected_at_ms,
        )
        .await
        .expect("rejected recovery");

    assert!(
        control.calls().is_empty(),
        "rejected verification never retries"
    );
    let updated = store
        .get_turn_cutoff(&opened.cutoff.id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(updated.kind, CutoffKind::AuthRejected);
    assert_eq!(updated.status, TurnCutoffStatus::Open);
    assert_eq!(updated.card_id.as_deref(), Some(card_id.as_str()));

    let card = store
        .card_by_id(&card_id)
        .expect("lookup")
        .expect("card row");
    assert_eq!(card.status, CardStatus::Open);
    assert_eq!(card.created_at_ms, 1_700_000_000_000);
    assert_eq!(card.updated_at_ms, rejected_at_ms);
    assert_ne!(card.current_revision_id, original_revision_id);
    let revision = store
        .card_revision(&card_id, &card.current_revision_id)
        .expect("lookup")
        .expect("revision row");
    let (title, body, actions) = expected_recovery_card(
        CutoffKind::AuthRejected,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        &opened.cutoff.id,
    );
    assert_eq!(card.title, title);
    assert_eq!(revision.body, body);
    assert_eq!(card.actions, actions);
    let original_revision = store
        .card_revision(&card_id, &original_revision_id)
        .expect("lookup")
        .expect("old revision");
    let (_, original_body, _) = expected_recovery_card(
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        &opened.cutoff.id,
    );
    assert_eq!(original_revision.body, original_body);

    let published = subscriber.try_recv().expect("published card revised");
    assert_eq!(published.event_type, EVENT_CARD_REVISED);
    assert_no_publish(&mut subscriber);
    assert_eq!(
        event_types(&store),
        vec![
            EVENT_CARD_CREATED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_CARD_REVISED.to_string(),
        ]
    );
    assert_eq!(
        model_roles_setting(&store).as_ref(),
        Some(&expected_override)
    );

    let second_at_ms = 1_700_000_020_000;
    service
        .recover_after_provider_key_verification(
            Provider::Deepseek,
            ProviderVerification::Rejected,
            second_at_ms,
        )
        .await
        .expect("repeated rejected recovery");
    assert!(control.calls().is_empty());
    let twice = store
        .get_turn_cutoff(&opened.cutoff.id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(twice.kind, CutoffKind::AuthRejected);
    assert_eq!(twice.card_id.as_deref(), Some(card_id.as_str()));
    let card_twice = store
        .card_by_id(&card_id)
        .expect("lookup")
        .expect("card row");
    assert_ne!(card_twice.current_revision_id, card.current_revision_id);
    assert_eq!(card_twice.title, title);
    assert_eq!(card_twice.actions, actions);
    let revision_twice = store
        .card_revision(&card_id, &card_twice.current_revision_id)
        .expect("lookup")
        .expect("revision row");
    assert_eq!(revision_twice.body, body);
    let published_twice = subscriber
        .try_recv()
        .expect("published second card revised");
    assert_eq!(published_twice.event_type, EVENT_CARD_REVISED);
    assert_no_publish(&mut subscriber);
    assert_eq!(store.snapshot().expect("snapshot").cards.len(), 1);
    assert_eq!(
        event_types(&store),
        vec![
            EVENT_CARD_CREATED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_CARD_REVISED.to_string(),
            EVENT_CARD_REVISED.to_string(),
        ]
    );
    assert_eq!(
        model_roles_setting(&store).as_ref(),
        Some(&expected_override)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_recovery_replaces_terminal_linked_card_and_keeps_old_card_frozen() {
    let (_directory, _home, store) = test_home();
    let session = entity(340);
    open_session(
        &store,
        &session,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let control = FakeControl::new(store.clone());
    let service =
        TurnCutoffService::new(store.clone(), publisher, None).with_retry_control(control.clone());

    let mut missing_input = auth_missing_input(&session, ModelRole::Mind, Provider::Deepseek);
    missing_input.created_at_ms = 1_700_000_000_000;
    let opened = service
        .record_failed_turn(missing_input)
        .await
        .expect("record")
        .expect("auth_missing cutoff");
    drain_open_pair(&mut subscriber);
    let old_card_id = opened.cutoff.card_id.clone().expect("linked card");

    store
        .answer_card(AnswerCardInput {
            command_id: entity(400),
            payload_hash: hash('f'),
            card_id: old_card_id.clone(),
            action_id: "action_open_settings".to_string(),
            answers: Vec::new(),
            source: CardActionSource::HostChrome,
            host_facts: CardEffectHostFacts::default(),
            created_at_ms: 1_700_000_005_000,
        })
        .expect("answer recovery card");
    let old_card = store
        .card_by_id(&old_card_id)
        .expect("lookup")
        .expect("old card");
    assert_eq!(old_card.status, CardStatus::Answered);
    let old_revision_id = old_card.current_revision_id.clone();
    let old_title = old_card.title.clone();
    let old_actions = old_card.actions.clone();
    let old_updated_at_ms = old_card.updated_at_ms;
    let old_revision = store
        .card_revision(&old_card_id, &old_revision_id)
        .expect("lookup")
        .expect("old revision");
    let still_open = store
        .get_turn_cutoff(&opened.cutoff.id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(still_open.status, TurnCutoffStatus::Open);
    assert_eq!(still_open.card_id.as_deref(), Some(old_card_id.as_str()));

    let rejected_at_ms = 1_700_000_010_000;
    service
        .recover_after_provider_key_verification(
            Provider::Deepseek,
            ProviderVerification::Rejected,
            rejected_at_ms,
        )
        .await
        .expect("rejected recovery");
    assert!(control.calls().is_empty());

    let updated = store
        .get_turn_cutoff(&opened.cutoff.id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(updated.kind, CutoffKind::AuthRejected);
    assert_eq!(updated.status, TurnCutoffStatus::Open);
    let new_card_id = updated.card_id.clone().expect("relinked card");
    assert_ne!(new_card_id, old_card_id);
    let new_card = store
        .card_by_id(&new_card_id)
        .expect("lookup")
        .expect("new card");
    assert_eq!(new_card.status, CardStatus::Open);
    assert_eq!(new_card.author, CardAuthor::Host);
    assert_eq!(new_card.created_at_ms, rejected_at_ms);
    assert_eq!(new_card.updated_at_ms, rejected_at_ms);
    let (title, body, actions) = expected_recovery_card(
        CutoffKind::AuthRejected,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        &opened.cutoff.id,
    );
    assert_eq!(new_card.title, title);
    let new_revision = store
        .card_revision(&new_card_id, &new_card.current_revision_id)
        .expect("lookup")
        .expect("new revision");
    assert_eq!(new_revision.body, body);
    assert_eq!(new_card.actions, actions);

    let frozen = store
        .card_by_id(&old_card_id)
        .expect("lookup")
        .expect("old card");
    assert_eq!(frozen.status, CardStatus::Answered);
    assert_eq!(frozen.title, old_title);
    assert_eq!(frozen.actions, old_actions);
    assert_eq!(frozen.current_revision_id, old_revision_id);
    assert_eq!(frozen.updated_at_ms, old_updated_at_ms);
    assert_eq!(frozen.answered_at_ms, Some(1_700_000_005_000));
    let frozen_revision = store
        .card_revision(&old_card_id, &old_revision_id)
        .expect("lookup")
        .expect("old revision");
    assert_eq!(frozen_revision.body, old_revision.body);

    let published = subscriber.try_recv().expect("published replacement card");
    assert_eq!(published.event_type, EVENT_CARD_CREATED);
    assert_eq!(
        published.refs.card_id.as_deref(),
        Some(new_card_id.as_str())
    );
    assert_no_publish(&mut subscriber);
    assert_eq!(
        event_types(&store),
        vec![
            EVENT_CARD_CREATED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_CARD_ANSWERED.to_string(),
            EVENT_CARD_CREATED.to_string(),
        ]
    );
    assert_eq!(store.snapshot().expect("snapshot").cards.len(), 2);
    assert_eq!(model_roles_setting(&store), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unverified_recovery_changes_nothing_and_does_not_retry() {
    let (_directory, _home, store) = test_home();
    let session = entity(350);
    open_session(
        &store,
        &session,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let control = FakeControl::new(store.clone());
    let service =
        TurnCutoffService::new(store.clone(), publisher, None).with_retry_control(control.clone());

    let mut missing_input = auth_missing_input(&session, ModelRole::Mind, Provider::Deepseek);
    missing_input.created_at_ms = 1_700_000_000_000;
    let opened = service
        .record_failed_turn(missing_input)
        .await
        .expect("record")
        .expect("auth_missing cutoff");
    drain_open_pair(&mut subscriber);
    let card_id = opened.cutoff.card_id.clone().expect("linked card");
    let card_before = store
        .card_by_id(&card_id)
        .expect("lookup")
        .expect("card row");
    let events_before = event_types(&store);
    let seq_before = store.snapshot().expect("snapshot").seq;
    let roles_before = model_roles_setting(&store);

    service
        .recover_after_provider_key_verification(
            Provider::Deepseek,
            ProviderVerification::Unverified,
            1_700_000_010_000,
        )
        .await
        .expect("unverified recovery");

    assert!(control.calls().is_empty());
    let cutoff_after = store
        .get_turn_cutoff(&opened.cutoff.id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(cutoff_after, opened.cutoff);
    let card_after = store
        .card_by_id(&card_id)
        .expect("lookup")
        .expect("card row");
    assert_eq!(card_after, card_before);
    assert_eq!(event_types(&store), events_before);
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before);
    assert_eq!(model_roles_setting(&store), roles_before);
    assert_no_publish(&mut subscriber);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_provider_status_opens_auth_rejected_with_matching_card() {
    let (_directory, _home, store) = test_home();
    let session = entity(360);
    open_session(
        &store,
        &session,
        "session-a",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let keychain = Arc::new(MemoryKeychain::new());
    let secret = Secret::new("sk-rejected-status-secret");
    keychain.store("deepseek", &secret).expect("store key");
    store
        .provider_key_status(ProviderKeyStatusInput {
            command_id: entity(500),
            payload_hash: hash('e'),
            provider: Provider::Deepseek,
            outcome: ProviderKeyStatusOutcome::Verified {
                verification: ProviderVerification::Rejected,
            },
            completed_at_ms: 1_700_000_000_400,
        })
        .expect("commit rejected provider status");

    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(
        store.clone(),
        publisher,
        Some(Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>),
    );
    let state = service
        .provider_key_state(Provider::Deepseek)
        .await
        .expect("key state");
    assert!(state.configured);
    assert!(!state.keychain_unavailable);
    assert_eq!(state.verification, ProviderVerification::Rejected);

    let mut input = pre_request_input(&session, Provider::Deepseek);
    input.created_at_ms = 1_700_000_001_000;
    let outcome = service
        .check_pre_request(input)
        .await
        .expect("pre-request check")
        .expect("auth_rejected cutoff");
    assert_eq!(outcome.cutoff.kind, CutoffKind::AuthRejected);
    assert_ne!(outcome.cutoff.kind, CutoffKind::AuthMissing);
    assert_recovery_card(
        &store,
        &outcome.cutoff,
        CutoffKind::AuthRejected,
        Provider::Deepseek,
        ModelRole::Mind,
        false,
        1_700_000_001_000,
    );
    let card_event = subscriber.try_recv().expect("published card");
    assert_eq!(card_event.event_type, EVENT_CARD_CREATED);
    let opened = subscriber.try_recv().expect("published opened");
    assert_eq!(opened.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(
        opened.payload.fields.get("kind"),
        Some(&json!("auth_rejected"))
    );
    assert_no_publish(&mut subscriber);
    assert_eq!(model_roles_setting(&store), None);
    let snapshot = store.snapshot().expect("snapshot");
    let serialized =
        serde_json::to_string(&(snapshot.settings, snapshot.sessions)).expect("serialize");
    assert!(!serialized.contains(secret.expose_secret()));
}
