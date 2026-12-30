//! Integration tests for provider key custody, verification, and sanitized
//! status through the Hub loopback command API (ADR 0005, 0011).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use tessik_contract::{
    CardAction, CardActionAuthoring, CardAuthor, CardAuthoring, CardEffect,
    CardEffectOpenProviderSettings, CardStatus, Command, CommandRequest, CutoffKind,
    EVENT_CARD_CREATED, EVENT_CARD_REVISED, EVENT_MODEL_ROLE_CHANGED,
    EVENT_PROVIDER_STATUS_CHANGED, EVENT_TURN_CUTOFF_RESOLVED, ModelRole, Provider, SessionKind,
    TurnCutoffStatus,
};
use tessik_core::keychain::{Keychain, KeychainError};
use tessik_core::{
    CardActionSource, CardAuthorScope, CardEffectHostFacts, CardIds, MemoryKeychain,
    OpenSessionRecord, RecoveryCardInput, Secret, VerificationRequest,
    VerificationTransportFailure, new_card_ids, new_turn_cutoff_id, recovery_card_authoring,
};
use tessik_hub::artifacts::ArtifactStore;
use tessik_hub::cutoffs::{TurnRetryControl, TurnRetryControlError};
use tessik_hub::effects::{UnavailableHostEffectExecutor, UnavailableHostEffectHandler};
use tessik_hub::logging::HubLogger;
use tessik_hub::provider_keys::ProviderKeyVerificationTransport;
use tessik_hub::runtime::{RuntimeState, RuntimeUnavailable, RuntimeUnavailableReason};
use tessik_hub::server::{self, ServeParams};
use tessik_hub::session_roles::SessionRoleRegistry;
use tessik_store::{AnswerCardInput, EventsQuery, OpenTurnCutoffInput, Store};

mod common;

const TOKEN: &str = "provider-key-loopback-token";

struct ScriptedTransport {
    captures: Mutex<Vec<CapturedVerification>>,
    results: Mutex<std::collections::VecDeque<Result<u16, VerificationTransportFailure>>>,
    default: Result<u16, VerificationTransportFailure>,
}

#[derive(Debug, Clone)]
struct CapturedVerification {
    method: String,
    url: String,
    auth_header_name: String,
    auth_header_prefix: String,
    auth_header_value: String,
    non_secret_headers: Vec<(String, String)>,
    timeout: Duration,
    max_discarded_body_bytes: usize,
    follows_redirects: bool,
    validates_certificates: bool,
    uses_proxy_override: bool,
}

impl ScriptedTransport {
    fn new() -> Self {
        Self {
            captures: Mutex::new(Vec::new()),
            results: Mutex::new(std::collections::VecDeque::new()),
            default: Ok(200),
        }
    }

    fn push(&self, result: Result<u16, VerificationTransportFailure>) {
        self.results.lock().expect("lock results").push_back(result);
    }

    fn captures(&self) -> Vec<CapturedVerification> {
        self.captures.lock().expect("lock captures").clone()
    }
}

impl ProviderKeyVerificationTransport for ScriptedTransport {
    fn verify(&self, request: &VerificationRequest) -> Result<u16, VerificationTransportFailure> {
        let (auth_name, auth_value) = request.auth_header();
        self.captures
            .lock()
            .expect("lock captures")
            .push(CapturedVerification {
                method: request.method().to_string(),
                url: request.url().to_string(),
                auth_header_name: auth_name.to_string(),
                auth_header_prefix: request.auth_header_prefix().to_string(),
                auth_header_value: auth_value.expose_secret().to_string(),
                non_secret_headers: request
                    .non_secret_headers()
                    .iter()
                    .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
                    .collect(),
                timeout: request.timeout(),
                max_discarded_body_bytes: request.max_discarded_body_bytes(),
                follows_redirects: request.follows_redirects(),
                validates_certificates: request.validates_certificates(),
                uses_proxy_override: request.uses_proxy_override(),
            });
        let mut results = self.results.lock().expect("lock results");
        results.pop_front().unwrap_or(self.default)
    }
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

async fn start_hub(
    home: PathBuf,
    store: Store,
    keychain: Arc<dyn Keychain + Send + Sync>,
    transport: Arc<ScriptedTransport>,
) -> TestServer {
    start_hub_with_retry_control(home, store, keychain, transport, None).await
}

async fn start_hub_with_retry_control(
    home: PathBuf,
    store: Store,
    keychain: Arc<dyn Keychain + Send + Sync>,
    transport: Arc<ScriptedTransport>,
    turn_retry_control: Option<Arc<dyn TurnRetryControl>>,
) -> TestServer {
    let logger = Arc::new(HubLogger::open(&home).expect("open test logger"));
    let artifacts = ArtifactStore::new(home.clone(), store.clone());
    let (listener, port) = server::bind_loopback(0).await.expect("bind loopback");
    let params = ServeParams {
        port,
        hub_name: "Tessik".to_string(),
        token: TOKEN.to_string(),
        dev_origin: None,
        store,
        home: home.clone(),
        artifacts,
        logger,
        effect_handler: Arc::new(UnavailableHostEffectHandler),
        effect_executor: Arc::new(UnavailableHostEffectExecutor),
        runtime: RuntimeState::Unavailable(RuntimeUnavailable {
            reason: RuntimeUnavailableReason::HubExecutableUnavailable,
        }),
        keychain,
        provider_keys: transport,
        session_roles: Arc::new(SessionRoleRegistry::new()),
        turn_retry_control,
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

struct RecordingControl {
    calls: Mutex<Vec<String>>,
    store: Option<Store>,
    resolved_before_retry: Mutex<Vec<bool>>,
}

impl RecordingControl {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            store: None,
            resolved_before_retry: Mutex::new(Vec::new()),
        })
    }

    /// Observes each retry call through the store so tests can prove a
    /// resolved Session had no open cut-off left when its retry ran.
    fn observing(store: Store) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            store: Some(store),
            resolved_before_retry: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("lock control calls").clone()
    }

    fn resolved_before_retry(&self) -> Vec<bool> {
        self.resolved_before_retry
            .lock()
            .expect("lock retry observations")
            .clone()
    }
}

impl TurnRetryControl for RecordingControl {
    fn retry_last_turn(&self, session_id: &str) -> Result<(), TurnRetryControlError> {
        self.calls
            .lock()
            .expect("lock control calls")
            .push(format!("retry:{session_id}"));
        if let Some(store) = &self.store {
            let open = store
                .get_open_turn_cutoff(session_id)
                .expect("open cutoff probe");
            self.resolved_before_retry
                .lock()
                .expect("lock retry observations")
                .push(open.is_none());
        }
        Ok(())
    }

    fn compact(&self, session_id: &str) -> Result<(), TurnRetryControlError> {
        self.calls
            .lock()
            .expect("lock control calls")
            .push(format!("compact:{session_id}"));
        Ok(())
    }
}

/// Post-commit retry control whose retry commands are always refused, the way
/// a Session runtime unable to accept the retry acknowledgment behaves.
struct FailingRetryControl {
    calls: Mutex<Vec<String>>,
}

impl FailingRetryControl {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("lock control calls").clone()
    }
}

impl TurnRetryControl for FailingRetryControl {
    fn retry_last_turn(&self, session_id: &str) -> Result<(), TurnRetryControlError> {
        self.calls
            .lock()
            .expect("lock control calls")
            .push(format!("retry:{session_id}"));
        Err(TurnRetryControlError::CommandFailed)
    }

    fn compact(&self, session_id: &str) -> Result<(), TurnRetryControlError> {
        self.calls
            .lock()
            .expect("lock control calls")
            .push(format!("compact:{session_id}"));
        Ok(())
    }
}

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

#[allow(clippy::too_many_arguments)]
fn seed_open_auth_cutoff(
    store: &Store,
    session_id: &str,
    cutoff_id: &str,
    kind: CutoffKind,
    provider: Provider,
    role: ModelRole,
    created_at_ms: i64,
) -> String {
    let card_ids = new_card_ids();
    let authoring = recovery_card_authoring(&RecoveryCardInput {
        kind,
        cutoff_id,
        session_id,
        project_id: None,
        task_id: None,
        drone_id: None,
        provider,
        target_role: role,
        other_provider_configured: false,
    });
    store
        .open_turn_cutoff_with_card(
            cutoff_id,
            OpenTurnCutoffInput {
                session_id: session_id.to_string(),
                project_id: None,
                task_id: None,
                drone_id: None,
                kind,
                stop_reason: "error".to_string(),
                error_status: None,
                error_id: None,
                retryable: None,
                failed_message_id: None,
                card_id: Some(card_ids.card_id.clone()),
                role: Some(role),
                provider: Some(provider),
                created_at_ms,
            },
            &CardAuthorScope::Host,
            &authoring,
            card_ids.clone(),
        )
        .expect("open cutoff with recovery card");
    card_ids.card_id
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

fn snapshot_session(snapshot: &Value, session_id: &str) -> Value {
    snapshot["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .find(|session| session["id"] == session_id)
        .cloned()
        .unwrap_or_else(|| panic!("missing session {session_id}: {snapshot}"))
}

fn expected_auth_rejected_action() -> CardAction {
    CardAction {
        id: "action_open_settings".to_string(),
        label: "Replace key".to_string(),
        default: Some(true),
        danger: None,
        declines: None,
        effect: Some(CardEffect::OpenProviderSettings(
            CardEffectOpenProviderSettings {
                provider: Provider::Deepseek,
            },
        )),
    }
}

fn assert_auth_rejected_wording(store: &Store, card_id: &str) {
    let card = store
        .card_by_id(card_id)
        .expect("card lookup")
        .expect("card row");
    let revision = store
        .card_revision(card_id, &card.current_revision_id)
        .expect("revision lookup")
        .expect("revision row");
    assert_eq!(card.title, "Your DeepSeek key was rejected");
    assert_eq!(
        revision.body,
        "DeepSeek did not accept the saved API key. Replace it in Settings; the unfinished \
         turn will run again once the key is verified."
    );
    assert_eq!(card.actions, vec![expected_auth_rejected_action()]);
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
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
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

fn command_body(command_id: &str, command: Command) -> String {
    serde_json::to_string(&CommandRequest {
        command_id: command_id.to_string(),
        command,
    })
    .expect("serialize command request")
}

fn post_command(port: u16, command_id: &str, command: Command) -> HttpResponse {
    let body = command_body(command_id, command);
    http_request(port, "POST", "/api/commands", Some(TOKEN), Some(&body))
}

fn get_json(port: u16, path: &str) -> HttpResponse {
    http_request(port, "GET", path, Some(TOKEN), None)
}

fn json(response: &HttpResponse) -> Value {
    serde_json::from_slice(&response.body).expect("response JSON")
}

fn assert_error(response: &HttpResponse, status: u16, code: &str) {
    assert_eq!(
        response.status,
        status,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    let value = json(response);
    let error = value.get("error").expect("error envelope");
    assert_eq!(error.get("code").and_then(Value::as_str), Some(code));
    assert_eq!(error.get("retryable").and_then(Value::as_bool), Some(false));
    assert!(
        error
            .get("requestId")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty())
    );
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack.len() >= needle.len()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn assert_absent(haystack: &[u8], needle: &str, context: &str) {
    assert!(
        !contains_bytes(haystack, needle.as_bytes()),
        "{context}: leaked {needle}"
    );
}

fn assert_provider_status_wire(
    value: &Value,
    provider: &str,
    configured: bool,
    verification: &str,
) {
    let statuses = value["settings"]["providerStatus"]
        .as_array()
        .expect("providerStatus array");
    let entry = statuses
        .iter()
        .find(|entry| entry["provider"] == provider)
        .unwrap_or_else(|| panic!("missing provider {provider}: {value}"));
    assert_eq!(
        entry,
        &json!({
            "provider": provider,
            "configured": configured,
            "verification": verification,
        })
    );
}

fn write_failed_keychain(error: KeychainError) -> impl Keychain + Send + Sync {
    struct Failing {
        error: KeychainError,
    }
    impl Keychain for Failing {
        fn store(&self, _account: &str, _secret: &Secret) -> Result<(), KeychainError> {
            Err(self.error)
        }
        fn load(&self, _account: &str) -> Result<Secret, KeychainError> {
            Err(self.error)
        }
        fn delete(&self, _account: &str) -> Result<(), KeychainError> {
            Err(self.error)
        }
    }
    Failing { error }
}

fn read_home_bytes(home: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    fn walk(dir: &Path, files: &mut Vec<(PathBuf, Vec<u8>)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let entry = entry.expect("home entry");
            let path = entry.path();
            if path.is_dir() {
                walk(&path, files);
            } else if let Ok(bytes) = std::fs::read(&path) {
                files.push((path, bytes));
            }
        }
    }
    walk(home, &mut files);
    files
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_key_flow_loopback_sanitization_and_key_absence_sweep() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let keychain = Arc::new(MemoryKeychain::new());
    let transport = Arc::new(ScriptedTransport::new());
    transport.push(Ok(200));
    transport.push(Ok(201));
    transport.push(Ok(401));
    let server = start_hub(
        home.clone(),
        store.clone(),
        keychain.clone() as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
    )
    .await;

    let deepseek_key = "notarealloopbackdeepseekkey";
    let zai_key = "notarealloopbackzaikey";
    let mut response_bodies = Vec::new();

    // Verify on a fresh provider: no network, no settings, no event, receipt only.
    let response = post_command(
        server.port,
        "cmd-verify-fresh",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    response_bodies.push(response.body.clone());
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    let value = json(&response);
    assert_eq!(
        value["result"],
        json!({
            "type": "provider_key_verified",
            "content": {
                "provider": "deepseek",
                "configured": false,
                "verification": "unverified",
            }
        })
    );
    assert!(transport.captures().is_empty());
    assert_eq!(store.snapshot().expect("snapshot").seq, 0);
    assert!(
        !store
            .snapshot()
            .expect("snapshot")
            .settings
            .contains_key("provider_status")
    );
    assert!(
        store
            .events(&EventsQuery {
                limit: 10,
                ..EventsQuery::default()
            })
            .expect("events")
            .is_empty()
    );
    // Replay the receipt-only verify without side effects.
    let replay_fresh = post_command(
        server.port,
        "cmd-verify-fresh",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    response_bodies.push(replay_fresh.body.clone());
    assert_eq!(replay_fresh.status, 200);
    assert_eq!(json(&replay_fresh)["result"], value["result"]);
    assert!(transport.captures().is_empty());
    assert!(
        !store
            .snapshot()
            .expect("snapshot")
            .settings
            .contains_key("provider_status")
    );

    // Save DeepSeek and z.AI keys with exact verification requests.
    let save_deepseek = post_command(
        server.port,
        "cmd-save-deepseek",
        Command::SaveProviderKey(tessik_contract::SaveProviderKey {
            provider: Provider::Deepseek,
            key: deepseek_key.to_string(),
        }),
    );
    response_bodies.push(save_deepseek.body.clone());
    assert_eq!(save_deepseek.status, 200);
    assert_eq!(
        json(&save_deepseek)["result"],
        json!({
            "type": "provider_key_saved",
            "content": {
                "provider": "deepseek",
                "configured": true,
                "verification": "verified",
            }
        })
    );
    let save_zai = post_command(
        server.port,
        "cmd-save-zai",
        Command::SaveProviderKey(tessik_contract::SaveProviderKey {
            provider: Provider::Zai,
            key: zai_key.to_string(),
        }),
    );
    response_bodies.push(save_zai.body.clone());
    assert_eq!(save_zai.status, 200);
    assert_eq!(
        json(&save_zai)["result"]["content"]["verification"],
        "verified"
    );

    let captures = transport.captures();
    assert_eq!(captures.len(), 2);
    let deepseek_request = &captures[0];
    assert_eq!(deepseek_request.method, "GET");
    assert_eq!(deepseek_request.url, "https://api.deepseek.com/models");
    assert_eq!(deepseek_request.auth_header_name, "authorization");
    assert_eq!(deepseek_request.auth_header_prefix, "Bearer ");
    assert_eq!(
        deepseek_request.auth_header_value,
        format!("Bearer {deepseek_key}")
    );
    assert!(deepseek_request.non_secret_headers.is_empty());
    assert_eq!(deepseek_request.timeout, Duration::from_secs(10));
    assert_eq!(deepseek_request.max_discarded_body_bytes, 16 * 1024);
    assert!(!deepseek_request.follows_redirects);
    assert!(deepseek_request.validates_certificates);
    assert!(!deepseek_request.uses_proxy_override);
    assert!(!deepseek_request.url.contains(deepseek_key));

    let zai_request = &captures[1];
    assert_eq!(zai_request.method, "GET");
    assert_eq!(zai_request.url, "https://api.z.ai/api/anthropic/v1/models");
    assert_eq!(zai_request.auth_header_name, "x-api-key");
    assert_eq!(zai_request.auth_header_prefix, "");
    assert_eq!(zai_request.auth_header_value, zai_key);
    assert_eq!(
        zai_request.non_secret_headers,
        vec![("anthropic-version".to_string(), "2023-06-01".to_string())]
    );
    assert_eq!(zai_request.timeout, Duration::from_secs(10));
    assert_eq!(zai_request.max_discarded_body_bytes, 16 * 1024);
    assert!(!zai_request.follows_redirects);
    assert!(zai_request.validates_certificates);
    assert!(!zai_request.uses_proxy_override);
    assert!(!zai_request.url.contains(zai_key));

    // Verify existing key: rejected retains key and updates sanitized status.
    let verify_deepseek = post_command(
        server.port,
        "cmd-verify-deepseek",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    response_bodies.push(verify_deepseek.body.clone());
    assert_eq!(verify_deepseek.status, 200);
    assert_eq!(
        json(&verify_deepseek)["result"],
        json!({
            "type": "provider_key_verified",
            "content": {
                "provider": "deepseek",
                "configured": true,
                "verification": "rejected",
            }
        })
    );
    assert_eq!(transport.captures().len(), 3);
    assert_eq!(
        keychain.load("deepseek").expect("retained").expose_secret(),
        deepseek_key
    );

    // Replay and conflict skip keychain and network side effects.
    let replay_save = post_command(
        server.port,
        "cmd-save-deepseek",
        Command::SaveProviderKey(tessik_contract::SaveProviderKey {
            provider: Provider::Deepseek,
            key: deepseek_key.to_string(),
        }),
    );
    response_bodies.push(replay_save.body.clone());
    assert_eq!(replay_save.status, 200);
    assert_eq!(json(&replay_save)["result"], json(&save_deepseek)["result"]);
    assert_eq!(transport.captures().len(), 3);
    let conflict = post_command(
        server.port,
        "cmd-save-deepseek",
        Command::SaveProviderKey(tessik_contract::SaveProviderKey {
            provider: Provider::Deepseek,
            key: "notarealconflictingkey".to_string(),
        }),
    );
    response_bodies.push(conflict.body.clone());
    assert_error(&conflict, 409, "conflict");
    assert_eq!(transport.captures().len(), 3);
    assert_eq!(
        keychain
            .load("deepseek")
            .expect("original retained")
            .expose_secret(),
        deepseek_key
    );

    // Verify missing key after removal does not call the network or write events.
    let removed = post_command(
        server.port,
        "cmd-remove-zai",
        Command::RemoveProviderKey(tessik_contract::RemoveProviderKey {
            provider: Provider::Zai,
        }),
    );
    response_bodies.push(removed.body.clone());
    assert_eq!(removed.status, 200);
    assert_eq!(
        json(&removed)["result"],
        json!({
            "type": "provider_key_removed",
            "content": {
                "provider": "zai",
                "configured": false,
                "verification": "unverified",
            }
        })
    );
    assert!(matches!(keychain.load("zai"), Err(KeychainError::NotFound)));
    let seq_after_remove = store.snapshot().expect("snapshot").seq;
    assert_eq!(seq_after_remove, 4);
    let verify_missing = post_command(
        server.port,
        "cmd-verify-zai-missing",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Zai,
        }),
    );
    response_bodies.push(verify_missing.body.clone());
    assert_eq!(verify_missing.status, 200);
    assert_eq!(
        json(&verify_missing)["result"],
        json!({
            "type": "provider_key_verified",
            "content": {
                "provider": "zai",
                "configured": false,
                "verification": "unverified",
            }
        })
    );
    assert_eq!(transport.captures().len(), 3);
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_after_remove);

    // Remove clears checkedAt for that account.
    let snapshot_after = store.snapshot().expect("snapshot");
    let raw_status = snapshot_after
        .settings
        .get("provider_status")
        .expect("provider_status setting");
    assert!(raw_status["deepseek"]["checkedAt"].is_i64());
    assert_eq!(raw_status["deepseek"]["verification"], "rejected");
    assert_eq!(raw_status["zai"], json!({"verification": "unverified"}));
    assert!(raw_status["zai"].get("checkedAt").is_none());

    // local_jev is not an account, config, or command target.
    let local_save = post_command(
        server.port,
        "cmd-local-save",
        Command::SaveProviderKey(tessik_contract::SaveProviderKey {
            provider: Provider::LocalJev,
            key: "local-jev-sentinel-should-not-store".to_string(),
        }),
    );
    response_bodies.push(local_save.body.clone());
    assert_error(&local_save, 400, "invalid_command");
    let local_remove = post_command(
        server.port,
        "cmd-local-remove",
        Command::RemoveProviderKey(tessik_contract::RemoveProviderKey {
            provider: Provider::LocalJev,
        }),
    );
    response_bodies.push(local_remove.body.clone());
    assert_error(&local_remove, 400, "invalid_command");
    let local_verify = post_command(
        server.port,
        "cmd-local-verify",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::LocalJev,
        }),
    );
    response_bodies.push(local_verify.body.clone());
    assert_error(&local_verify, 400, "invalid_command");
    assert!(matches!(
        keychain.load("local_jev"),
        Err(KeychainError::NotFound)
    ));

    // Validation rejects invalid keys without leaking them.
    let invalid_key = "notarealinvalidkey\nwithnewline";
    let invalid = post_command(
        server.port,
        "cmd-invalid-key",
        Command::SaveProviderKey(tessik_contract::SaveProviderKey {
            provider: Provider::Deepseek,
            key: invalid_key.to_string(),
        }),
    );
    response_bodies.push(invalid.body.clone());
    assert_error(&invalid, 400, "invalid_command");
    assert_absent(&invalid.body, invalid_key, "invalid key error response");

    // Emit an ordinary Card so the sweep covers card bodies.
    store
        .emit_card(
            &CardAuthorScope::Host,
            &CardAuthoring {
                project_id: None,
                task_id: None,
                drone_id: None,
                session_id: None,
                title: "Ordinary Card".to_string(),
                body: "Ordinary card body with no provider key".to_string(),
                actions: vec![CardActionAuthoring {
                    id: "ok".to_string(),
                    label: "OK".to_string(),
                    default: Some(true),
                    danger: None,
                    declines: None,
                    effect: None,
                }],
                evidence: None,
            },
            CardIds {
                card_id: "018f0000-0000-7000-8000-000000000777".to_string(),
                revision_id: "018f0000-0000-7000-8000-000000000778".to_string(),
            },
            1_800_000_000_000,
        )
        .expect("emit ordinary card");

    // Snapshot and events responses are sanitized.
    let snapshot_response = get_json(server.port, "/api/snapshot");
    response_bodies.push(snapshot_response.body.clone());
    assert_eq!(snapshot_response.status, 200);
    let snapshot_value = json(&snapshot_response);
    assert_provider_status_wire(&snapshot_value, "deepseek", true, "rejected");
    assert_provider_status_wire(&snapshot_value, "zai", false, "unverified");
    let snapshot_text = String::from_utf8_lossy(&snapshot_response.body);
    for forbidden in [
        "checkedAt",
        "local_jev",
        "sub_mind",
        deepseek_key,
        zai_key,
        "local-jev-sentinel-should-not-store",
    ] {
        assert!(
            !snapshot_text.contains(forbidden),
            "snapshot leaked {forbidden}: {snapshot_text}"
        );
    }

    let events_response = get_json(server.port, "/api/events");
    response_bodies.push(events_response.body.clone());
    assert_eq!(events_response.status, 200);
    let events_value = json(&events_response);
    let events = events_value["events"].as_array().expect("events array");
    assert_eq!(events.len(), 5);
    let provider_status_events: Vec<&Value> = events
        .iter()
        .filter(|event| event["type"] == "provider_status_changed")
        .collect();
    assert_eq!(provider_status_events.len(), 4);
    for event in provider_status_events {
        assert_eq!(event["actor"], json!({"kind": "host"}));
        assert_eq!(
            event["refs"],
            json!({
                "projectId": null,
                "taskId": null,
                "droneId": null,
                "cardId": null,
                "sessionId": null,
            })
        );
        let payload = event["payload"].as_object().expect("event payload");
        let mut keys: Vec<&str> = payload.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["configured", "provider", "verification"]);
    }
    assert!(events.iter().any(|event| event["type"] == "card_created"));
    let events_text = String::from_utf8_lossy(&events_response.body);
    for forbidden in ["checkedAt", "local_jev", deepseek_key, zai_key] {
        assert!(
            !events_text.contains(forbidden),
            "events leaked {forbidden}: {events_text}"
        );
    }

    // No provider keys in logs, store files, command results, or card bodies.
    server.stop().await;
    tokio::task::yield_now().await;
    store.close_clean().expect("close clean");
    let sentinels = [
        deepseek_key,
        zai_key,
        "notarealconflictingkey",
        "notarealinvalidkey\nwithnewline",
        "local-jev-sentinel-should-not-store",
    ];
    for body in &response_bodies {
        let text = String::from_utf8_lossy(body);
        for sentinel in sentinels {
            assert!(
                !text.contains(sentinel),
                "HTTP response leaked {sentinel}: {text}"
            );
        }
    }
    let files = read_home_bytes(&home);
    assert!(!files.is_empty());
    let log_dir = home.join("logs");
    assert!(log_dir.join("hub.log").exists());
    for (path, bytes) in &files {
        for sentinel in sentinels {
            assert_absent(bytes, sentinel, &format!("home file {}", path.display()));
        }
        if path.starts_with(&log_dir) {
            let text = String::from_utf8_lossy(bytes);
            for forbidden in ["local_jev", "authorization", "x-api-key", "checkedAt"] {
                assert!(
                    !text.contains(forbidden),
                    "log {} leaked {forbidden}: {text}",
                    path.display()
                );
            }
        }
    }
    let db_bytes = std::fs::read(home.join("hub.db")).expect("read hub.db");
    assert_absent(&db_bytes, "local_jev", "hub.db");
    assert_absent(&db_bytes, "authorization", "hub.db");
    let cards_snapshot = snapshot_value["cards"].as_array().expect("cards");
    assert_eq!(cards_snapshot.len(), 1);
    assert_eq!(cards_snapshot[0]["title"], json!("Ordinary Card"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keychain_unavailable_mode_keeps_hub_serving_and_returns_503() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    store
        .set_setting(
            "provider_status",
            r#"{"deepseek":{"verification":"verified","checkedAt":123}}"#,
            123,
        )
        .expect("seed provider status");
    let keychain: Arc<dyn Keychain + Send + Sync> =
        Arc::new(write_failed_keychain(KeychainError::Unavailable));
    let transport = Arc::new(ScriptedTransport::new());
    let server = start_hub(home, store.clone(), keychain, Arc::clone(&transport)).await;

    let snapshot_response = get_json(server.port, "/api/snapshot");
    assert_eq!(snapshot_response.status, 200);
    let snapshot_value = json(&snapshot_response);
    assert_provider_status_wire(&snapshot_value, "deepseek", false, "unverified");
    assert_provider_status_wire(&snapshot_value, "zai", false, "unverified");
    assert_absent(&snapshot_response.body, "checkedAt", "unavailable snapshot");

    let key = "notarealunavailablekey";
    for (id, command) in [
        (
            "cmd-unavailable-save",
            Command::SaveProviderKey(tessik_contract::SaveProviderKey {
                provider: Provider::Deepseek,
                key: key.to_string(),
            }),
        ),
        (
            "cmd-unavailable-remove",
            Command::RemoveProviderKey(tessik_contract::RemoveProviderKey {
                provider: Provider::Deepseek,
            }),
        ),
        (
            "cmd-unavailable-verify",
            Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
                provider: Provider::Deepseek,
            }),
        ),
    ] {
        let response = post_command(server.port, id, command);
        assert_error(&response, 503, "keychain_unavailable");
        assert_absent(&response.body, key, "keychain unavailable response");
    }
    assert!(transport.captures().is_empty());
    // Failed commands wrote neither settings, events, nor receipts.
    assert_eq!(store.snapshot().expect("snapshot").seq, 0);
    assert_eq!(
        store
            .snapshot()
            .expect("snapshot")
            .settings
            .get("provider_status"),
        Some(&json!({"deepseek": {"verification": "verified", "checkedAt": 123}}))
    );
    assert!(
        store
            .events(&EventsQuery {
                limit: 10,
                ..EventsQuery::default()
            })
            .expect("events")
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keychain_failure_and_delete_failure_return_500_keychain_failure() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    struct MixedKeychain;
    impl Keychain for MixedKeychain {
        fn store(&self, _account: &str, _secret: &Secret) -> Result<(), KeychainError> {
            Err(KeychainError::Store)
        }
        fn load(&self, _account: &str) -> Result<Secret, KeychainError> {
            Err(KeychainError::Store)
        }
        fn delete(&self, _account: &str) -> Result<(), KeychainError> {
            Err(KeychainError::Delete)
        }
    }
    let keychain: Arc<dyn Keychain + Send + Sync> = Arc::new(MixedKeychain);
    let transport = Arc::new(ScriptedTransport::new());
    let server = start_hub(home, store.clone(), keychain, Arc::clone(&transport)).await;
    let key = "notarealkeychainfailurekey";

    for (id, command) in [
        (
            "cmd-fail-save",
            Command::SaveProviderKey(tessik_contract::SaveProviderKey {
                provider: Provider::Deepseek,
                key: key.to_string(),
            }),
        ),
        (
            "cmd-fail-remove",
            Command::RemoveProviderKey(tessik_contract::RemoveProviderKey {
                provider: Provider::Deepseek,
            }),
        ),
        (
            "cmd-fail-verify",
            Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
                provider: Provider::Deepseek,
            }),
        ),
    ] {
        let response = post_command(server.port, id, command);
        assert_error(&response, 500, "keychain_failure");
        assert_absent(&response.body, key, "keychain failure response");
    }
    assert!(transport.captures().is_empty());
    assert_eq!(store.snapshot().expect("snapshot").seq, 0);
    assert!(
        !store
            .snapshot()
            .expect("snapshot")
            .settings
            .contains_key("provider_status")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_status_snapshot_remains_sanitized_with_configured_keys() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let keychain = Arc::new(MemoryKeychain::new());
    let transport = Arc::new(ScriptedTransport::new());
    let server = start_hub(
        home,
        store,
        keychain.clone() as Arc<dyn Keychain + Send + Sync>,
        transport,
    )
    .await;
    let key = "notarealsnapshotkey";
    let response = post_command(
        server.port,
        "cmd-save-snapshot",
        Command::SaveProviderKey(tessik_contract::SaveProviderKey {
            provider: Provider::Deepseek,
            key: key.to_string(),
        }),
    );
    assert_eq!(response.status, 200);
    let snapshot_response = get_json(server.port, "/api/snapshot");
    assert_eq!(snapshot_response.status, 200);
    let value = json(&snapshot_response);
    assert_provider_status_wire(&value, "deepseek", true, "verified");
    assert_provider_status_wire(&value, "zai", false, "unverified");
    let text = String::from_utf8_lossy(&snapshot_response.body);
    assert!(!text.contains("checkedAt"));
    assert!(!text.contains("local_jev"));
    assert!(!text.contains(key));
    let _ = keychain.load("deepseek");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_key_command_recovers_matching_open_auth_cutoff_once_and_replays_cleanly() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session_main = entity(700);
    let session_zai = entity(701);
    open_session(
        &store,
        &session_main,
        "session-main",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_zai,
        "session-zai",
        SessionKind::Mind,
        1_700_000_000_100,
    );

    let cutoff_main = new_turn_cutoff_id();
    let card_main = seed_open_auth_cutoff(
        &store,
        &session_main,
        &cutoff_main,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );
    let cutoff_zai = new_turn_cutoff_id();
    let card_zai = seed_open_auth_cutoff(
        &store,
        &session_zai,
        &cutoff_zai,
        CutoffKind::AuthMissing,
        Provider::Zai,
        ModelRole::SpecialCircumstances,
        1_700_000_000_100,
    );

    let override_json =
        r#"{"drone":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}"#;
    store
        .set_setting("model_roles", override_json, 1_700_000_000_050)
        .expect("seed model roles");
    let expected_override: Value = serde_json::from_str(override_json).expect("override json");

    let keychain = Arc::new(MemoryKeychain::new());
    keychain
        .store("deepseek", &Secret::new("notarealverifiedrecoverykey"))
        .expect("store deepseek key");
    let transport = Arc::new(ScriptedTransport::new());
    transport.push(Ok(200));
    let control = RecordingControl::new();
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    let before = json(&get_json(server.port, "/api/snapshot"));
    assert_eq!(
        snapshot_session(&before, &session_main)["paused"],
        json!(true)
    );
    assert_eq!(
        snapshot_session(&before, &session_main)["openCutoff"]["id"],
        json!(cutoff_main)
    );
    assert_eq!(
        snapshot_session(&before, &session_zai)["paused"],
        json!(true)
    );

    let response = post_command(
        server.port,
        "cmd-verify-recovery",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        json(&response)["result"],
        json!({
            "type": "provider_key_verified",
            "content": {
                "provider": "deepseek",
                "configured": true,
                "verification": "verified",
            }
        })
    );
    assert_eq!(transport.captures().len(), 1);
    assert_eq!(control.calls(), vec![format!("retry:{session_main}")]);

    let main_after = store
        .get_turn_cutoff(&cutoff_main)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(main_after.status, TurnCutoffStatus::Resolved);
    assert!(main_after.resolved_at.is_some());
    assert_eq!(
        store
            .card_by_id(&card_main)
            .expect("lookup")
            .expect("card row")
            .status,
        CardStatus::Open
    );
    let zai_after = store
        .get_turn_cutoff(&cutoff_zai)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(zai_after.status, TurnCutoffStatus::Open);
    assert_eq!(zai_after.kind, CutoffKind::AuthMissing);
    assert_eq!(zai_after.card_id.as_deref(), Some(card_zai.as_str()));

    let events = event_types(&store);
    assert_eq!(
        events
            .iter()
            .filter(|event| *event == EVENT_TURN_CUTOFF_RESOLVED)
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| *event == EVENT_PROVIDER_STATUS_CHANGED)
            .count(),
        1
    );
    assert!(!events.iter().any(|event| event == EVENT_MODEL_ROLE_CHANGED));
    assert_eq!(
        events[events.len() - 2..],
        [
            EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            EVENT_TURN_CUTOFF_RESOLVED.to_string()
        ],
        "provider status event must precede cutoff recovery event"
    );
    let api_events = json(&get_json(server.port, "/api/events"));
    let wire_types: Vec<&str> = api_events["events"]
        .as_array()
        .expect("events array")
        .iter()
        .filter_map(|event| event["type"].as_str())
        .collect();
    assert!(wire_types.contains(&EVENT_TURN_CUTOFF_RESOLVED));
    assert!(wire_types.contains(&EVENT_PROVIDER_STATUS_CHANGED));

    let after = json(&get_json(server.port, "/api/snapshot"));
    let main_session = snapshot_session(&after, &session_main);
    assert_eq!(main_session["paused"], json!(false));
    assert_eq!(main_session["openCutoff"], Value::Null);
    assert_eq!(
        snapshot_session(&after, &session_zai)["paused"],
        json!(true)
    );
    assert_eq!(
        common::model_roles_setting(&store).as_ref(),
        Some(&expected_override)
    );

    // A new matching open cut-off seeded after the fresh commit must stay
    // untouched when the same commandId replays: the receipt returns its
    // stored result without re-running recovery or retrying the Session.
    let new_cutoff = new_turn_cutoff_id();
    let new_card = seed_open_auth_cutoff(
        &store,
        &session_main,
        &new_cutoff,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_020_000,
    );
    let paused_after_seed = json(&get_json(server.port, "/api/snapshot"));
    assert_eq!(
        snapshot_session(&paused_after_seed, &session_main)["paused"],
        json!(true)
    );
    let seq_after = store.snapshot().expect("snapshot").seq;
    let events_after = event_types(&store);
    let replay = post_command(
        server.port,
        "cmd-verify-recovery",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(replay.status, 200);
    assert_eq!(json(&replay)["result"], json(&response)["result"]);
    assert_eq!(transport.captures().len(), 1);
    assert_eq!(control.calls(), vec![format!("retry:{session_main}")]);
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_after);
    assert_eq!(event_types(&store), events_after);
    let new_cutoff_after = store
        .get_turn_cutoff(&new_cutoff)
        .expect("lookup")
        .expect("new cutoff row");
    assert_eq!(new_cutoff_after.status, TurnCutoffStatus::Open);
    assert_eq!(new_cutoff_after.kind, CutoffKind::AuthMissing);
    assert_eq!(
        store
            .card_by_id(&new_card)
            .expect("lookup")
            .expect("new card row")
            .status,
        CardStatus::Open
    );
    assert_eq!(
        common::model_roles_setting(&store).as_ref(),
        Some(&expected_override)
    );

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_key_command_updates_auth_cutoff_cards_without_retry_or_role_changes() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session_open = entity(710);
    let session_answered = entity(711);
    open_session(
        &store,
        &session_open,
        "session-open",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_answered,
        "session-answered",
        SessionKind::Mind,
        1_700_000_000_100,
    );

    let cutoff_open = new_turn_cutoff_id();
    let card_open = seed_open_auth_cutoff(
        &store,
        &session_open,
        &cutoff_open,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );
    let cutoff_answered = new_turn_cutoff_id();
    let card_answered = seed_open_auth_cutoff(
        &store,
        &session_answered,
        &cutoff_answered,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_100,
    );
    let open_original = store
        .card_by_id(&card_open)
        .expect("lookup")
        .expect("card row");
    let open_original_revision_id = open_original.current_revision_id.clone();
    let open_original_created_at_ms = open_original.created_at_ms;

    store
        .answer_card(AnswerCardInput {
            command_id: entity(800),
            payload_hash: hash('f'),
            card_id: card_answered.clone(),
            action_id: "action_open_settings".to_string(),
            answers: Vec::new(),
            source: CardActionSource::HostChrome,
            host_facts: CardEffectHostFacts::default(),
            created_at_ms: 1_700_000_005_000,
        })
        .expect("answer recovery card");
    let answered_before = store
        .card_by_id(&card_answered)
        .expect("lookup")
        .expect("card row");
    assert_eq!(answered_before.status, CardStatus::Answered);
    let frozen_revision_id = answered_before.current_revision_id.clone();
    let frozen_revision = store
        .card_revision(&card_answered, &frozen_revision_id)
        .expect("lookup")
        .expect("revision row");

    let override_json =
        r#"{"drone":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}"#;
    store
        .set_setting("model_roles", override_json, 1_700_000_000_050)
        .expect("seed model roles");
    let expected_override: Value = serde_json::from_str(override_json).expect("override json");

    let keychain = Arc::new(MemoryKeychain::new());
    keychain
        .store("deepseek", &Secret::new("notarealrejectedrecoverykey"))
        .expect("store deepseek key");
    let transport = Arc::new(ScriptedTransport::new());
    transport.push(Ok(401));
    let control = RecordingControl::new();
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    let response = post_command(
        server.port,
        "cmd-verify-rejected-recovery",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        json(&response)["result"],
        json!({
            "type": "provider_key_verified",
            "content": {
                "provider": "deepseek",
                "configured": true,
                "verification": "rejected",
            }
        })
    );
    assert_eq!(transport.captures().len(), 1);
    assert!(control.calls().is_empty(), "rejected never retries");
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(
        snapshot
            .settings
            .get("provider_status")
            .expect("provider_status setting")["deepseek"]["verification"],
        json!("rejected")
    );

    let open_cutoff_after = store
        .get_turn_cutoff(&cutoff_open)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(open_cutoff_after.kind, CutoffKind::AuthRejected);
    assert_eq!(open_cutoff_after.status, TurnCutoffStatus::Open);
    assert_eq!(
        open_cutoff_after.card_id.as_deref(),
        Some(card_open.as_str())
    );
    let open_card_after = store
        .card_by_id(&card_open)
        .expect("lookup")
        .expect("card row");
    assert_eq!(open_card_after.status, CardStatus::Open);
    assert_eq!(open_card_after.created_at_ms, open_original_created_at_ms);
    assert_ne!(
        open_card_after.current_revision_id,
        open_original_revision_id
    );
    assert_auth_rejected_wording(&store, &card_open);
    let old_revision = store
        .card_revision(&card_open, &open_original_revision_id)
        .expect("lookup")
        .expect("old revision");
    assert_eq!(
        old_revision.body,
        "Tessik can't use DeepSeek because no API key is saved. Add one in Settings; the \
         unfinished turn will run again once the key is verified."
    );

    let answered_cutoff_after = store
        .get_turn_cutoff(&cutoff_answered)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(answered_cutoff_after.kind, CutoffKind::AuthRejected);
    assert_eq!(answered_cutoff_after.status, TurnCutoffStatus::Open);
    let replacement_card_id = answered_cutoff_after
        .card_id
        .clone()
        .expect("relinked card");
    assert_ne!(replacement_card_id, card_answered);
    let replacement_card = store
        .card_by_id(&replacement_card_id)
        .expect("lookup")
        .expect("replacement card row");
    assert_eq!(replacement_card.author, CardAuthor::Host);
    assert_eq!(replacement_card.status, CardStatus::Open);
    assert_eq!(
        replacement_card.created_at_ms,
        replacement_card.updated_at_ms
    );
    assert_auth_rejected_wording(&store, &replacement_card_id);

    let frozen_after = store
        .card_by_id(&card_answered)
        .expect("lookup")
        .expect("old card row");
    assert_eq!(frozen_after, answered_before);
    let frozen_revision_after = store
        .card_revision(&card_answered, &frozen_revision_id)
        .expect("lookup")
        .expect("old revision row");
    assert_eq!(frozen_revision_after, frozen_revision);

    let events = event_types(&store);
    assert_eq!(
        events
            .iter()
            .filter(|event| *event == EVENT_CARD_REVISED)
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| *event == EVENT_CARD_CREATED)
            .count(),
        3
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| *event == EVENT_TURN_CUTOFF_RESOLVED)
            .count(),
        0
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| *event == EVENT_PROVIDER_STATUS_CHANGED)
            .count(),
        1
    );
    assert!(!events.iter().any(|event| event == EVENT_MODEL_ROLE_CHANGED));
    assert_eq!(
        events[events.len() - 3..],
        [
            EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            EVENT_CARD_REVISED.to_string(),
            EVENT_CARD_CREATED.to_string()
        ],
        "provider status event must precede cutoff Card recovery events"
    );
    assert_eq!(
        common::model_roles_setting(&store).as_ref(),
        Some(&expected_override)
    );

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_save_key_command_recovers_matching_open_auth_cutoff_once_and_replays_cleanly() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session = entity(760);
    open_session(
        &store,
        &session,
        "session-save-recovery",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let cutoff_id = new_turn_cutoff_id();
    let card_id = seed_open_auth_cutoff(
        &store,
        &session,
        &cutoff_id,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );

    let keychain = Arc::new(MemoryKeychain::new());
    let transport = Arc::new(ScriptedTransport::new());
    transport.push(Ok(200));
    let control = RecordingControl::new();
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    let response = post_command(
        server.port,
        "cmd-save-recovery",
        Command::SaveProviderKey(tessik_contract::SaveProviderKey {
            provider: Provider::Deepseek,
            key: "notarealverifiedsaverecoverykey".to_string(),
        }),
    );
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        json(&response)["result"],
        json!({
            "type": "provider_key_saved",
            "content": {
                "provider": "deepseek",
                "configured": true,
                "verification": "verified",
            }
        })
    );
    assert_eq!(transport.captures().len(), 1);
    assert_eq!(control.calls(), vec![format!("retry:{session}")]);
    let cutoff_after = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(cutoff_after.status, TurnCutoffStatus::Resolved);
    let events = event_types(&store);
    assert_eq!(
        events[events.len() - 2..],
        [
            EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            EVENT_TURN_CUTOFF_RESOLVED.to_string()
        ],
        "provider status event must precede cutoff recovery event"
    );

    let new_cutoff = new_turn_cutoff_id();
    let new_card = seed_open_auth_cutoff(
        &store,
        &session,
        &new_cutoff,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_020_000,
    );
    let seq_after = store.snapshot().expect("snapshot").seq;
    let events_after = event_types(&store);
    let replay = post_command(
        server.port,
        "cmd-save-recovery",
        Command::SaveProviderKey(tessik_contract::SaveProviderKey {
            provider: Provider::Deepseek,
            key: "notarealverifiedsaverecoverykey".to_string(),
        }),
    );
    assert_eq!(replay.status, 200);
    assert_eq!(json(&replay)["result"], json(&response)["result"]);
    assert_eq!(transport.captures().len(), 1);
    assert_eq!(control.calls(), vec![format!("retry:{session}")]);
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_after);
    assert_eq!(event_types(&store), events_after);
    assert_eq!(
        store
            .get_turn_cutoff(&new_cutoff)
            .expect("lookup")
            .expect("new cutoff row")
            .status,
        TurnCutoffStatus::Open
    );
    assert_eq!(
        store
            .card_by_id(&new_card)
            .expect("lookup")
            .expect("new card row")
            .status,
        CardStatus::Open
    );
    assert_eq!(
        store
            .card_by_id(&card_id)
            .expect("lookup")
            .expect("resolved cutoff card row")
            .status,
        CardStatus::Open
    );

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_save_key_command_updates_auth_cutoff_card_wording_without_retry() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session = entity(761);
    open_session(
        &store,
        &session,
        "session-save-rejected",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let cutoff_id = new_turn_cutoff_id();
    let card_id = seed_open_auth_cutoff(
        &store,
        &session,
        &cutoff_id,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );

    let keychain = Arc::new(MemoryKeychain::new());
    let transport = Arc::new(ScriptedTransport::new());
    transport.push(Ok(401));
    let control = RecordingControl::new();
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    let response = post_command(
        server.port,
        "cmd-save-rejected-recovery",
        Command::SaveProviderKey(tessik_contract::SaveProviderKey {
            provider: Provider::Deepseek,
            key: "notarealrejectedsaverecoverykey".to_string(),
        }),
    );
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        json(&response)["result"],
        json!({
            "type": "provider_key_saved",
            "content": {
                "provider": "deepseek",
                "configured": true,
                "verification": "rejected",
            }
        })
    );
    assert_eq!(transport.captures().len(), 1);
    assert!(control.calls().is_empty(), "rejected never retries");
    let cutoff_after = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(cutoff_after.kind, CutoffKind::AuthRejected);
    assert_eq!(cutoff_after.status, TurnCutoffStatus::Open);
    assert_eq!(cutoff_after.card_id.as_deref(), Some(card_id.as_str()));
    assert_auth_rejected_wording(&store, &card_id);
    let events = event_types(&store);
    assert_eq!(
        events[events.len() - 2..],
        [
            EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            EVENT_CARD_REVISED.to_string()
        ],
        "provider status event must precede Card recovery event"
    );

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unverified_key_command_leaves_open_auth_cutoff_and_card_unchanged() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session = entity(720);
    open_session(
        &store,
        &session,
        "session-unverified",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let cutoff_id = new_turn_cutoff_id();
    let card_id = seed_open_auth_cutoff(
        &store,
        &session,
        &cutoff_id,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );
    let override_json =
        r#"{"drone":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}"#;
    store
        .set_setting("model_roles", override_json, 1_700_000_000_050)
        .expect("seed model roles");
    let expected_override: Value = serde_json::from_str(override_json).expect("override json");

    let cutoff_before = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff row");
    let card_before = store
        .card_by_id(&card_id)
        .expect("lookup")
        .expect("card row");
    let events_before = event_types(&store);

    let keychain = Arc::new(MemoryKeychain::new());
    keychain
        .store("deepseek", &Secret::new("notarealunverifiedrecoverykey"))
        .expect("store deepseek key");
    let transport = Arc::new(ScriptedTransport::new());
    transport.push(Ok(500));
    let control = RecordingControl::new();
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    let response = post_command(
        server.port,
        "cmd-verify-unverified-recovery",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        json(&response)["result"],
        json!({
            "type": "provider_key_verified",
            "content": {
                "provider": "deepseek",
                "configured": true,
                "verification": "unverified",
            }
        })
    );
    assert_eq!(transport.captures().len(), 1);
    assert!(control.calls().is_empty(), "unverified never retries");
    assert_eq!(
        store.snapshot().expect("snapshot").settings["provider_status"]["deepseek"]["verification"],
        json!("unverified")
    );
    assert_eq!(
        store
            .get_turn_cutoff(&cutoff_id)
            .expect("lookup")
            .expect("cutoff row"),
        cutoff_before
    );
    assert_eq!(
        store
            .card_by_id(&card_id)
            .expect("lookup")
            .expect("card row"),
        card_before
    );
    let mut expected_events = events_before;
    expected_events.push(EVENT_PROVIDER_STATUS_CHANGED.to_string());
    assert_eq!(event_types(&store), expected_events);
    assert_eq!(
        common::model_roles_setting(&store).as_ref(),
        Some(&expected_override)
    );

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_key_verify_stays_receipt_only_without_network_retry_or_cutoff_changes() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session = entity(730);
    open_session(
        &store,
        &session,
        "session-missing",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let cutoff_id = new_turn_cutoff_id();
    let card_id = seed_open_auth_cutoff(
        &store,
        &session,
        &cutoff_id,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );
    let override_json =
        r#"{"drone":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}"#;
    store
        .set_setting("model_roles", override_json, 1_700_000_000_050)
        .expect("seed model roles");
    let expected_override: Value = serde_json::from_str(override_json).expect("override json");

    let cutoff_before = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff row");
    let card_before = store
        .card_by_id(&card_id)
        .expect("lookup")
        .expect("card row");
    let events_before = event_types(&store);
    let seq_before = store.snapshot().expect("snapshot").seq;

    let keychain = Arc::new(MemoryKeychain::new());
    let transport = Arc::new(ScriptedTransport::new());
    let control = RecordingControl::new();
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    let response = post_command(
        server.port,
        "cmd-verify-missing-recovery",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        json(&response)["result"],
        json!({
            "type": "provider_key_verified",
            "content": {
                "provider": "deepseek",
                "configured": false,
                "verification": "unverified",
            }
        })
    );
    assert!(transport.captures().is_empty());
    assert!(control.calls().is_empty());
    assert_eq!(
        store
            .get_turn_cutoff(&cutoff_id)
            .expect("lookup")
            .expect("cutoff row"),
        cutoff_before
    );
    assert_eq!(
        store
            .card_by_id(&card_id)
            .expect("lookup")
            .expect("card row"),
        card_before
    );
    assert_eq!(event_types(&store), events_before);
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before);
    assert!(
        !store
            .snapshot()
            .expect("snapshot")
            .settings
            .contains_key("provider_status")
    );
    assert_eq!(
        common::model_roles_setting(&store).as_ref(),
        Some(&expected_override)
    );

    let replay = post_command(
        server.port,
        "cmd-verify-missing-recovery",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(replay.status, 200);
    assert_eq!(json(&replay)["result"], json(&response)["result"]);
    assert!(transport.captures().is_empty());
    assert!(control.calls().is_empty());
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before);
    assert_eq!(event_types(&store), events_before);

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keychain_unavailable_key_commands_return_503_without_cutoff_recovery() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session = entity(740);
    open_session(
        &store,
        &session,
        "session-unavailable",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let cutoff_id = new_turn_cutoff_id();
    let card_id = seed_open_auth_cutoff(
        &store,
        &session,
        &cutoff_id,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );
    let override_json =
        r#"{"drone":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}"#;
    store
        .set_setting("model_roles", override_json, 1_700_000_000_050)
        .expect("seed model roles");
    let expected_override: Value = serde_json::from_str(override_json).expect("override json");

    let cutoff_before = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff row");
    let card_before = store
        .card_by_id(&card_id)
        .expect("lookup")
        .expect("card row");
    let events_before = event_types(&store);
    let seq_before = store.snapshot().expect("snapshot").seq;

    let keychain: Arc<dyn Keychain + Send + Sync> =
        Arc::new(write_failed_keychain(KeychainError::Unavailable));
    let transport = Arc::new(ScriptedTransport::new());
    let control = RecordingControl::new();
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        keychain,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    for (id, command) in [
        (
            "cmd-unavailable-recovery-verify",
            Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
                provider: Provider::Deepseek,
            }),
        ),
        (
            "cmd-unavailable-recovery-save",
            Command::SaveProviderKey(tessik_contract::SaveProviderKey {
                provider: Provider::Deepseek,
                key: "notarealunavailablerecoverykey".to_string(),
            }),
        ),
    ] {
        let response = post_command(server.port, id, command);
        assert_error(&response, 503, "keychain_unavailable");
        assert_absent(&response.body, "notarealunavailablerecoverykey", "response");
    }
    assert!(transport.captures().is_empty());
    assert!(control.calls().is_empty());
    assert_eq!(
        store
            .get_turn_cutoff(&cutoff_id)
            .expect("lookup")
            .expect("cutoff row"),
        cutoff_before
    );
    assert_eq!(
        store
            .card_by_id(&card_id)
            .expect("lookup")
            .expect("card row"),
        card_before
    );
    assert_eq!(event_types(&store), events_before);
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before);
    assert_eq!(
        common::model_roles_setting(&store).as_ref(),
        Some(&expected_override)
    );

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remove_provider_key_never_retries_or_changes_open_cutoff_or_model_roles() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session = entity(750);
    open_session(
        &store,
        &session,
        "session-remove",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let cutoff_id = new_turn_cutoff_id();
    let card_id = seed_open_auth_cutoff(
        &store,
        &session,
        &cutoff_id,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );
    let override_json =
        r#"{"drone":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}"#;
    store
        .set_setting("model_roles", override_json, 1_700_000_000_050)
        .expect("seed model roles");
    let expected_override: Value = serde_json::from_str(override_json).expect("override json");

    let cutoff_before = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff row");
    let card_before = store
        .card_by_id(&card_id)
        .expect("lookup")
        .expect("card row");
    let events_before = event_types(&store);

    let keychain = Arc::new(MemoryKeychain::new());
    keychain
        .store("deepseek", &Secret::new("notarealremoverecoverykey"))
        .expect("store deepseek key");
    let transport = Arc::new(ScriptedTransport::new());
    let control = RecordingControl::new();
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    let response = post_command(
        server.port,
        "cmd-remove-recovery",
        Command::RemoveProviderKey(tessik_contract::RemoveProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        json(&response)["result"],
        json!({
            "type": "provider_key_removed",
            "content": {
                "provider": "deepseek",
                "configured": false,
                "verification": "unverified",
            }
        })
    );
    assert!(transport.captures().is_empty());
    assert!(control.calls().is_empty());
    assert_eq!(
        store
            .get_turn_cutoff(&cutoff_id)
            .expect("lookup")
            .expect("cutoff row"),
        cutoff_before
    );
    assert_eq!(
        store
            .card_by_id(&card_id)
            .expect("lookup")
            .expect("card row"),
        card_before
    );
    let mut expected_events = events_before;
    expected_events.push(EVENT_PROVIDER_STATUS_CHANGED.to_string());
    assert_eq!(event_types(&store), expected_events);
    assert_eq!(
        common::model_roles_setting(&store).as_ref(),
        Some(&expected_override)
    );

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_key_command_resolves_every_matching_cutoff_atomically_and_repeat_is_status_only()
{
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session_missing = entity(810);
    let session_rejected = entity(811);
    let session_zai = entity(812);
    let session_contextless = entity(813);
    for (session, dir_name, created_at_ms) in [
        (&session_missing, "session-missing", 1_700_000_000_000),
        (&session_rejected, "session-rejected", 1_700_000_000_100),
        (&session_zai, "session-zai", 1_700_000_000_200),
        (
            &session_contextless,
            "session-contextless",
            1_700_000_000_300,
        ),
    ] {
        open_session(&store, session, dir_name, SessionKind::Mind, created_at_ms);
    }

    let cutoff_missing = new_turn_cutoff_id();
    seed_open_auth_cutoff(
        &store,
        &session_missing,
        &cutoff_missing,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );
    let cutoff_rejected = new_turn_cutoff_id();
    seed_open_auth_cutoff(
        &store,
        &session_rejected,
        &cutoff_rejected,
        CutoffKind::AuthRejected,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_100,
    );
    let cutoff_zai = new_turn_cutoff_id();
    let card_zai = seed_open_auth_cutoff(
        &store,
        &session_zai,
        &cutoff_zai,
        CutoffKind::AuthMissing,
        Provider::Zai,
        ModelRole::SpecialCircumstances,
        1_700_000_000_200,
    );
    // A cut-off without role/provider context never matches key recovery.
    store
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

    let keychain = Arc::new(MemoryKeychain::new());
    keychain
        .store("deepseek", &Secret::new("notarealmultirecoverykey"))
        .expect("store deepseek key");
    let transport = Arc::new(ScriptedTransport::new());
    transport.push(Ok(200));
    let control = RecordingControl::observing(store.clone());
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    let response = post_command(
        server.port,
        "cmd-multi-verify",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        json(&response)["result"]["content"]["verification"],
        json!("verified")
    );

    // One atomic commit resolved both matching cut-offs; each matched Session
    // received exactly one retry and no retry ran while its cut-off was still
    // open.
    assert_eq!(
        control.calls(),
        vec![
            format!("retry:{session_missing}"),
            format!("retry:{session_rejected}")
        ]
    );
    assert_eq!(control.resolved_before_retry(), vec![true, true]);
    for (cutoff_id, session) in [
        (&cutoff_missing, &session_missing),
        (&cutoff_rejected, &session_rejected),
    ] {
        let cutoff = store
            .get_turn_cutoff(cutoff_id)
            .expect("lookup")
            .expect("cutoff row");
        assert_eq!(cutoff.status, TurnCutoffStatus::Resolved);
        assert!(cutoff.resolved_at.is_some());
        let after = json(&get_json(server.port, "/api/snapshot"));
        assert_eq!(snapshot_session(&after, session)["paused"], json!(false));
    }
    let zai_after = store
        .get_turn_cutoff(&cutoff_zai)
        .expect("lookup")
        .expect("zai cutoff");
    assert_eq!(zai_after.status, TurnCutoffStatus::Open);
    assert_eq!(zai_after.kind, CutoffKind::AuthMissing);
    assert_eq!(zai_after.card_id.as_deref(), Some(card_zai.as_str()));
    let contextless = store
        .get_open_turn_cutoff(&session_contextless)
        .expect("contextless lookup")
        .expect("contextless cutoff");
    assert_eq!(contextless.kind, CutoffKind::AuthMissing);

    let events = event_types(&store);
    assert_eq!(
        events
            .iter()
            .filter(|event| *event == EVENT_TURN_CUTOFF_RESOLVED)
            .count(),
        2
    );
    assert_eq!(
        events[events.len() - 3..],
        [
            EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            EVENT_TURN_CUTOFF_RESOLVED.to_string(),
            EVENT_TURN_CUTOFF_RESOLVED.to_string(),
        ],
        "provider status event must precede cutoff recovery events"
    );

    // A fresh repeat finds no matching open cut-off: a status-only commit with
    // no extra retries and no extra cutoff events.
    let seq_before_repeat = store.snapshot().expect("snapshot").seq;
    let events_before_repeat = event_types(&store);
    let repeat = post_command(
        server.port,
        "cmd-multi-verify-repeat",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(repeat.status, 200);
    assert_eq!(json(&repeat)["result"], json(&response)["result"]);
    assert_eq!(control.calls().len(), 2);
    assert_eq!(control.resolved_before_retry(), vec![true, true]);
    assert_eq!(
        store.snapshot().expect("snapshot").seq,
        seq_before_repeat + 1
    );
    let events_after_repeat = event_types(&store);
    assert_eq!(events_after_repeat.len(), events_before_repeat.len() + 1);
    assert_eq!(
        events_after_repeat[events_after_repeat.len() - 1],
        EVENT_PROVIDER_STATUS_CHANGED.to_string()
    );

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_key_command_matches_cutoffs_through_current_model_role_resolution() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session_default = entity(820);
    let session_repinned = entity(821);
    open_session(
        &store,
        &session_default,
        "session-default",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    open_session(
        &store,
        &session_repinned,
        "session-repinned",
        SessionKind::Mind,
        1_700_000_000_100,
    );

    // Mind now resolves to zai, so a deepseek-tagged mind cut-off stops
    // matching deepseek recovery while a zai-tagged one still matches.
    let override_json =
        r#"{"mind":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"high"}}"#;
    store
        .set_setting("model_roles", override_json, 1_700_000_000_050)
        .expect("set model roles");
    let expected_override: Value = serde_json::from_str(override_json).expect("override json");

    let cutoff_default = new_turn_cutoff_id();
    seed_open_auth_cutoff(
        &store,
        &session_default,
        &cutoff_default,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );
    let cutoff_repinned = new_turn_cutoff_id();
    seed_open_auth_cutoff(
        &store,
        &session_repinned,
        &cutoff_repinned,
        CutoffKind::AuthMissing,
        Provider::Zai,
        ModelRole::Mind,
        1_700_000_000_100,
    );

    let keychain = Arc::new(MemoryKeychain::new());
    keychain
        .store("deepseek", &Secret::new("notarealrolematchingkey"))
        .expect("store deepseek key");
    keychain
        .store("zai", &Secret::new("notarealzairolematchingkey"))
        .expect("store zai key");
    let transport = Arc::new(ScriptedTransport::new());
    let control = RecordingControl::new();
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    let deepseek = post_command(
        server.port,
        "cmd-role-deepseek",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(
        deepseek.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&deepseek.body)
    );
    assert_eq!(
        json(&deepseek)["result"]["content"]["verification"],
        json!("verified")
    );
    assert!(
        control.calls().is_empty(),
        "deepseek must not match when mind resolves to zai"
    );
    for cutoff_id in [&cutoff_default, &cutoff_repinned] {
        let cutoff = store
            .get_turn_cutoff(cutoff_id)
            .expect("lookup")
            .expect("cutoff row");
        assert_eq!(cutoff.status, TurnCutoffStatus::Open);
    }

    let zai = post_command(
        server.port,
        "cmd-role-zai",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Zai,
        }),
    );
    assert_eq!(
        zai.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&zai.body)
    );
    assert_eq!(
        json(&zai)["result"]["content"]["verification"],
        json!("verified")
    );
    assert_eq!(control.calls(), vec![format!("retry:{session_repinned}")]);
    let repinned_after = store
        .get_turn_cutoff(&cutoff_repinned)
        .expect("lookup")
        .expect("repinned cutoff");
    assert_eq!(repinned_after.status, TurnCutoffStatus::Resolved);
    let default_after = store
        .get_turn_cutoff(&cutoff_default)
        .expect("lookup")
        .expect("default cutoff");
    assert_eq!(default_after.status, TurnCutoffStatus::Open);
    assert_eq!(
        common::model_roles_setting(&store).as_ref(),
        Some(&expected_override)
    );

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_key_command_resolves_all_matching_cutoffs_when_post_commit_retry_fails() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let logs_dir = home.join("logs");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session_a = entity(830);
    let session_b = entity(831);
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
    let cutoff_a = new_turn_cutoff_id();
    seed_open_auth_cutoff(
        &store,
        &session_a,
        &cutoff_a,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );
    let cutoff_b = new_turn_cutoff_id();
    seed_open_auth_cutoff(
        &store,
        &session_b,
        &cutoff_b,
        CutoffKind::AuthRejected,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_100,
    );

    let keychain = Arc::new(MemoryKeychain::new());
    keychain
        .store("deepseek", &Secret::new("notarealfailingretrykey"))
        .expect("store deepseek key");
    let transport = Arc::new(ScriptedTransport::new());
    transport.push(Ok(200));
    let control = FailingRetryControl::new();
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    // The post-commit retry refusal is logged sanitized, never surfaced as a
    // command failure: the committed verification result still returns.
    let response = post_command(
        server.port,
        "cmd-failing-retry-verify",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        json(&response)["result"]["content"]["verification"],
        json!("verified")
    );

    // Every matching cut-off resolved in the committed transaction even though
    // both post-commit retry commands were refused.
    assert_eq!(
        control.calls(),
        vec![format!("retry:{session_a}"), format!("retry:{session_b}")]
    );
    for cutoff_id in [&cutoff_a, &cutoff_b] {
        let cutoff = store
            .get_turn_cutoff(cutoff_id)
            .expect("lookup")
            .expect("cutoff row");
        assert_eq!(cutoff.status, TurnCutoffStatus::Resolved);
    }
    for session in [&session_a, &session_b] {
        let snapshot = json(&get_json(server.port, "/api/snapshot"));
        assert_eq!(snapshot_session(&snapshot, session)["paused"], json!(false));
    }

    let mut records = Vec::new();
    for (_name, path) in common::log_file_entries(&logs_dir) {
        let text = std::fs::read_to_string(&path).expect("read log file");
        records.extend(common::parse_structured_log_lines(&text, "hub log"));
    }
    let recovery_errors: Vec<&Value> = records
        .iter()
        .filter(|record| record["event"] == json!("turn_cutoff_recovery_error"))
        .collect();
    assert_eq!(recovery_errors.len(), 1, "records: {records:?}");
    assert_eq!(recovery_errors[0]["provider"], json!("deepseek"));
    assert_eq!(
        recovery_errors[0]["reason"],
        json!("turn retry control failed")
    );

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_rejected_key_command_revises_card_again_without_duplicate_cards() {
    let dir = TempDir::new().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let session = entity(840);
    open_session(
        &store,
        &session,
        "session-repeat-rejected",
        SessionKind::Mind,
        1_700_000_000_000,
    );
    let cutoff_id = new_turn_cutoff_id();
    let card_id = seed_open_auth_cutoff(
        &store,
        &session,
        &cutoff_id,
        CutoffKind::AuthMissing,
        Provider::Deepseek,
        ModelRole::Mind,
        1_700_000_000_000,
    );

    let keychain = Arc::new(MemoryKeychain::new());
    keychain
        .store("deepseek", &Secret::new("notarealrepeatrejectedkey"))
        .expect("store deepseek key");
    let transport = Arc::new(ScriptedTransport::new());
    transport.push(Ok(401));
    transport.push(Ok(401));
    let control = RecordingControl::new();
    let server = start_hub_with_retry_control(
        home,
        store.clone(),
        Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>,
        Arc::clone(&transport),
        Some(Arc::clone(&control) as Arc<dyn TurnRetryControl>),
    )
    .await;

    let first = post_command(
        server.port,
        "cmd-repeat-rejected-1",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(
        first.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&first.body)
    );
    assert_eq!(
        json(&first)["result"]["content"]["verification"],
        json!("rejected")
    );
    assert!(control.calls().is_empty(), "rejected never retries");
    let cutoff_after_first = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(cutoff_after_first.kind, CutoffKind::AuthRejected);
    assert_eq!(cutoff_after_first.status, TurnCutoffStatus::Open);
    assert_eq!(
        cutoff_after_first.card_id.as_deref(),
        Some(card_id.as_str())
    );
    let card_after_first = store
        .card_by_id(&card_id)
        .expect("lookup")
        .expect("card row");
    assert_eq!(card_after_first.status, CardStatus::Open);
    let revision_first = store
        .card_revision(&card_id, &card_after_first.current_revision_id)
        .expect("lookup")
        .expect("first revised revision");
    assert_eq!(revision_first.revision_number, 2);
    assert_auth_rejected_wording(&store, &card_id);

    // A second rejected verification revises the same open Card again instead
    // of authoring a duplicate Card.
    let second = post_command(
        server.port,
        "cmd-repeat-rejected-2",
        Command::VerifyProviderKey(tessik_contract::VerifyProviderKey {
            provider: Provider::Deepseek,
        }),
    );
    assert_eq!(
        second.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&second.body)
    );
    assert_eq!(
        json(&second)["result"]["content"]["verification"],
        json!("rejected")
    );
    assert!(control.calls().is_empty());
    let cutoff_after_second = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(cutoff_after_second.kind, CutoffKind::AuthRejected);
    assert_eq!(
        cutoff_after_second.card_id.as_deref(),
        Some(card_id.as_str())
    );
    let card_after_second = store
        .card_by_id(&card_id)
        .expect("lookup")
        .expect("card row");
    assert_ne!(
        card_after_second.current_revision_id,
        card_after_first.current_revision_id
    );
    let revision_second = store
        .card_revision(&card_id, &card_after_second.current_revision_id)
        .expect("lookup")
        .expect("second revised revision");
    assert_eq!(revision_second.revision_number, 3);
    assert_eq!(
        store.snapshot().expect("snapshot").cards.len(),
        1,
        "a repeated rejection never authors a duplicate Card"
    );
    let events = event_types(&store);
    assert_eq!(
        events
            .iter()
            .filter(|event| *event == EVENT_CARD_REVISED)
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| *event == EVENT_CARD_CREATED)
            .count(),
        1
    );

    server.stop().await;
}
