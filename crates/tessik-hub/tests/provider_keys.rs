//! Integration tests for provider key custody, verification, and sanitized
//! status through the Hub loopback command API (ADR 0005, 0011).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use tessik_contract::{CardActionAuthoring, CardAuthoring, Command, CommandRequest, Provider};
use tessik_core::keychain::{Keychain, KeychainError};
use tessik_core::{
    CardAuthorScope, CardIds, MemoryKeychain, Secret, VerificationRequest,
    VerificationTransportFailure,
};
use tessik_hub::artifacts::ArtifactStore;
use tessik_hub::effects::{UnavailableHostEffectExecutor, UnavailableHostEffectHandler};
use tessik_hub::logging::HubLogger;
use tessik_hub::provider_keys::ProviderKeyVerificationTransport;
use tessik_hub::runtime::{RuntimeState, RuntimeUnavailable, RuntimeUnavailableReason};
use tessik_hub::server::{self, ServeParams};
use tessik_hub::session_roles::SessionRoleRegistry;
use tessik_store::{EventsQuery, Store};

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
    let logger = Arc::new(HubLogger::open(&home).expect("open test logger"));
    let artifacts = ArtifactStore::new(home, store.clone());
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
        keychain,
        provider_keys: transport,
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
