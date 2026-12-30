//! TES-88 end-to-end acceptance conformance tests for model roles, provider
//! keys, typed adapter failure classification, and turn recovery through the
//! public Hub, CLI, and agent Session seams (ADR 0004, 0005, 0011).
//!
//! This target is classified as a smoke test: it drives the real
//! `tessik-cli` binary against the served loopback HTTP surface and the real
//! agent Session worker over the scripted OMP stand-in binary. Every test
//! runs against a temporary `TESSIK_HOME`, the core in-memory keychain
//! backend, a scripted verification transport, and an injected retry clock
//! where timing matters. No test contacts a real provider, spawns a real OMP
//! binary, or waits on wall-clock quiescence windows: turn endings are proven
//! by explicit terminal lifecycle events plus channel and condition-variable
//! synchronization. Secret sentinels are swept across every observable
//! surface, including the raw bytes of every HTTP response.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use tempfile::TempDir;
use tessik_agent::launch::{HostEnvironment, SessionModel, SessionProfile, SessionRequest};
use tessik_agent::omp::{OmpCapabilities, VerifiedOmpBinary};
use tessik_agent::rpc::limits::RpcLimits;
use tessik_agent::session::{Session, SessionClock, SessionClockError, UsageRecorder};
use tessik_contract::{
    AnswerCard, CardAction, CardAuthor, CardEffect, CardEffectOpenProviderSettings,
    CardEffectRetryTurn, CardEffectUseOtherProvider, CutoffKind, EVENT_CARD_ANSWERED,
    EVENT_CARD_CREATED, EVENT_TURN_CUTOFF_OPENED, EVENT_TURN_CUTOFF_RESOLVED, EVENT_USAGE_RECORDED,
    SessionEvent, TurnCutoffStatus,
};
use tessik_contract::{
    Command as HubCommand, CommandRequest, EVENT_MODEL_ROLE_CHANGED, EVENT_PROVIDER_STATUS_CHANGED,
    ModelRole, Provider, ProviderVerification, ThinkingLevel,
};
use tessik_core::keychain::Keychain;
use tessik_core::{
    CardEffectExecutionPlan, HostToolCall, HostToolHandler, HostToolRefusal, HostToolScope,
    NETWORK_TRANSIENT_RETRY_DELAY_MS, ProviderKeyState,
};
use tessik_core::{MemoryKeychain, VerificationTransportFailure};
use tessik_hub::artifacts::ArtifactStore;
use tessik_hub::cutoffs::{
    FailedTurnCutoffInput, TurnCutoffService, TurnRetryClock, TurnRetryControl,
    TurnRetryControlError,
};
use tessik_hub::effects::{
    HostEffectContext, HostEffectError, HostEffectExecutor, HostEffectHandler,
};
use tessik_hub::logging::HubLogger;
use tessik_hub::provider_keys::ProviderKeyVerificationTransport;
use tessik_hub::publisher::EventPublisher;
use tessik_hub::runtime::{RuntimeState, RuntimeUnavailable, RuntimeUnavailableReason};
use tessik_hub::server::{self, ServeParams};
use tessik_hub::session_roles::SessionRoleRegistry;
use tessik_hub::usage::{HubUsageRecorder, UsageAttribution, UsageIngestionService};
use tessik_store::{EventsQuery, Store};
use tokio::sync::watch;

mod common;

const TOKEN: &str = "tes88-e2e-loopback-token";

/// Sentinel API keys used across the suite. Each value is unique so a leak
/// can never be confused with another secret or benign text.
const DEEPSEEK_KEY: &str = "sk-deepseek-tes88-e2e-sentinel-9a4c1f";
const ZAI_KEY: &str = "sk-zai-tes88-e2e-sentinel-2b7d63";

// ---------------------------------------------------------------------------
// Binary discovery
// ---------------------------------------------------------------------------

/// Resolve a workspace binary next to the compiled test profile by walking
/// ancestor directories of the running test executable. `CARGO_BIN_EXE_*`
/// only exists for binaries declared by the current package, so cross-package
/// binaries such as `tessik-cli` and `tessik-omp-standin` are located by walk.
fn sibling_binary(name: &str) -> PathBuf {
    let exe = std::env::current_exe().expect("current test executable path");
    let target = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let mut dir = exe.parent();
    while let Some(current) = dir {
        let candidate = current.join(&target);
        if candidate.is_file() {
            return candidate;
        }
        dir = current.parent();
    }
    panic!(
        "missing {target} next to the test profile; build it first with \
         `cargo build -p tessik-cli -p tessik-agent --bin tessik-omp-standin`"
    )
}

// ---------------------------------------------------------------------------
// Scripted provider key verification transport
// ---------------------------------------------------------------------------

/// In-memory [`ProviderKeyVerificationTransport`] stand-in that records every
/// verification request and replies with scripted statuses. The real HTTPS
/// client is never constructed by this suite, so no test can reach a provider.
struct ScriptedTransport {
    captures: Mutex<Vec<CapturedVerification>>,
    results: Mutex<std::collections::VecDeque<Result<u16, VerificationTransportFailure>>>,
    default: Result<u16, VerificationTransportFailure>,
}

/// One captured verification request with every field the transport policy
/// defines, so tests can assert the exact origin, header, and safety shape.
#[derive(Debug, Clone, PartialEq)]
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
    fn new() -> Arc<Self> {
        Arc::new(Self {
            captures: Mutex::new(Vec::new()),
            results: Mutex::new(std::collections::VecDeque::new()),
            default: Ok(200),
        })
    }

    /// Queue the next scripted verification outcome; later calls fall back to
    /// the 200 default.
    fn push(&self, result: Result<u16, VerificationTransportFailure>) {
        self.results.lock().expect("lock results").push_back(result);
    }

    fn captures(&self) -> Vec<CapturedVerification> {
        self.captures.lock().expect("lock captures").clone()
    }
}

impl ProviderKeyVerificationTransport for ScriptedTransport {
    fn verify(
        &self,
        request: &tessik_core::VerificationRequest,
    ) -> Result<u16, VerificationTransportFailure> {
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

// ---------------------------------------------------------------------------
// In-process Hub harness
// ---------------------------------------------------------------------------

struct TestHub {
    port: u16,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl TestHub {
    async fn stop(mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
            let _ = handle.await;
        }
    }
}

impl Drop for TestHub {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

/// One complete temporary environment: `TESSIK_HOME`, Record store, in-memory
/// keychain, and the served Hub loopback endpoint discovered through
/// `<home>/hub.json`.
struct TestEnv {
    _dir: TempDir,
    home: PathBuf,
    fake_home: PathBuf,
    store: Store,
    keychain: Arc<MemoryKeychain>,
    keychain_seam: Arc<dyn tessik_core::keychain::Keychain + Send + Sync>,
    transport: Arc<ScriptedTransport>,
    publisher: EventPublisher,
    clock: Arc<ManualClock>,
    effect_bridge: Arc<EffectBridge>,
    retry_control: Arc<RetryControlBridge>,
    worker_sender: WorkerSender,
    worker_inbox: Option<std::sync::mpsc::Receiver<WorkerCommand>>,
    hub: TestHub,
}

impl TestEnv {
    async fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let home = dir.path().join("home");
        let fake_home = dir.path().join("fake-home");
        std::fs::create_dir_all(&home).expect("home dir");
        std::fs::create_dir_all(&fake_home).expect("fake home dir");
        let store = Store::open(&home.join("hub.db")).expect("open store");
        let keychain = Arc::new(MemoryKeychain::new());
        let transport = ScriptedTransport::new();
        let logger = Arc::new(HubLogger::open(&home).expect("open test logger"));
        let artifacts = ArtifactStore::new(home.clone(), store.clone());
        let (listener, port) = server::bind_loopback(0).await.expect("bind loopback");
        let keychain_cloned = Arc::clone(&keychain);
        let keychain_seam: Arc<dyn tessik_core::keychain::Keychain + Send + Sync> = keychain_cloned;
        let transport_cloned = Arc::clone(&transport);
        let transport_seam: Arc<dyn ProviderKeyVerificationTransport> = transport_cloned;
        let publisher = EventPublisher::new(64);
        let clock = ManualClock::new(INJECTED_NOW_MS);
        let (worker_tx, worker_inbox) = std::sync::mpsc::channel();
        let worker_sender = WorkerSender(worker_tx);
        let effect_bridge = Arc::new(EffectBridge::new(worker_sender.clone()));
        let retry_control = Arc::new(RetryControlBridge::new(worker_sender.clone()));
        let handler_cloned = Arc::clone(&effect_bridge);
        let handler_seam: Arc<dyn HostEffectHandler> = handler_cloned;
        let executor_cloned = Arc::clone(&effect_bridge);
        let executor_seam: Arc<dyn HostEffectExecutor> = executor_cloned;
        let control_cloned = Arc::clone(&retry_control);
        let control_seam: Arc<dyn TurnRetryControl> = control_cloned;
        let params = ServeParams {
            port,
            hub_name: "Tessik".to_string(),
            token: TOKEN.to_string(),
            dev_origin: None,
            store: store.clone(),
            home: home.clone(),
            artifacts,
            logger,
            effect_handler: handler_seam,
            effect_executor: executor_seam,
            runtime: RuntimeState::Unavailable(RuntimeUnavailable {
                reason: RuntimeUnavailableReason::HubExecutableUnavailable,
            }),
            keychain: Arc::clone(&keychain_seam),
            provider_keys: Arc::clone(&transport_seam),
            session_roles: Arc::new(SessionRoleRegistry::new()),
            turn_retry_control: Some(control_seam),
        };
        let handle = tokio::spawn(async move {
            if let Err(error) = server::serve(listener, params, std::future::pending::<()>()).await
            {
                panic!("test hub serve failed: {error}");
            }
        });
        tessik_hub::home::write_hub_json(&home, &format!("http://127.0.0.1:{port}"), TOKEN)
            .expect("write hub.json");
        Self {
            _dir: dir,
            home,
            fake_home,
            store,
            keychain,
            keychain_seam,
            transport,
            publisher,
            clock,
            effect_bridge,
            retry_control,
            worker_sender,
            worker_inbox: Some(worker_inbox),
            hub: TestHub {
                port,
                handle: Some(handle),
            },
        }
    }

    fn cli(&self) -> Command {
        let mut command = Command::new(sibling_binary("tessik-cli"));
        for var in ["XDG_DATA_HOME", "LOCALAPPDATA", "TESSIK_HOME"] {
            command.env_remove(var);
        }
        command.env("TESSIK_HOME", &self.home);
        command.env("HOME", &self.fake_home);
        command
    }

    /// Run the CLI with arguments and no stdin input.
    fn run_cli(&self, args: &[&str]) -> Output {
        self.cli().args(args).output().expect("run tessik-cli")
    }

    /// Run the CLI with arguments and one line of stdin input, tolerating the
    /// broken pipe a usage refusal produces before the child reads stdin.
    fn run_cli_with_stdin(&self, args: &[&str], input: &str) -> Output {
        let mut child = self
            .cli()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn tessik-cli");
        {
            let mut stdin = child.stdin.take().expect("stdin pipe");
            if let Err(error) = stdin.write_all(input.as_bytes()) {
                assert_eq!(
                    error.kind(),
                    std::io::ErrorKind::BrokenPipe,
                    "write stdin: {error}"
                );
            }
        }
        child.wait_with_output().expect("wait tessik-cli")
    }

    /// Build the test-driven [`TurnCutoffService`] sharing this environment's
    /// store, publisher, keychain seam, injected clock, and retry control.
    fn cutoff_service(&self) -> TurnCutoffService {
        let control = Arc::clone(&self.retry_control);
        let control_seam: Arc<dyn TurnRetryControl> = control;
        let clock_cloned = Arc::clone(&self.clock);
        let clock_seam: Arc<dyn TurnRetryClock> = clock_cloned;
        TurnCutoffService::new(
            self.store.clone(),
            self.publisher.clone(),
            Some(Arc::clone(&self.keychain_seam)),
        )
        .with_retry_clock(clock_seam)
        .with_retry_control(control_seam)
    }

    /// Spawn the dedicated Session worker thread owning one real agent
    /// `Session` against the scripted OMP stand-in.
    fn spawn_session_worker(&mut self, usage_recorder: Box<dyn UsageRecorder>) -> SessionWorker {
        let inbox = self
            .worker_inbox
            .take()
            .expect("session worker inbox not yet taken");
        SessionWorker::spawn(
            self.worker_sender.clone(),
            inbox,
            self.home.clone(),
            Arc::clone(&self.keychain_seam),
            Arc::new(self.store.clone()),
            usage_recorder,
        )
    }
}

// ---------------------------------------------------------------------------
// Raw loopback HTTP helpers
// ---------------------------------------------------------------------------

/// One parsed raw HTTP response. `raw` preserves the complete response byte
/// stream (status line, headers, and body) so leak sweeps prove the bearer
/// token and provider keys never appear anywhere on the wire, including in
/// the header block that body-only parsing would discard.
struct HttpResponse {
    status: u16,
    raw: Vec<u8>,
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
    HttpResponse { status, raw, body }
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

fn post_command(port: u16, command_id: &str, command: &HubCommand) -> HttpResponse {
    let body = serde_json::to_string(&CommandRequest {
        command_id: command_id.to_string(),
        command: command.clone(),
    })
    .expect("serialize command request");
    http_request(port, "POST", "/api/commands", Some(TOKEN), Some(&body))
}

// ---------------------------------------------------------------------------
// Sweep helpers
// ---------------------------------------------------------------------------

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
        "{context}: leaked {needle:?}"
    );
}

/// Read every regular file under `root` recursively for byte-level sweeps.
fn read_home_bytes(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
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
    walk(root, &mut files);
    files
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

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_cli_ok(output: &Output, expected_stdout: &str) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_of(output)
    );
    assert_eq!(stdout_of(output), expected_stdout);
    assert!(stderr_of(output).is_empty(), "unexpected stderr");
}

const DEFAULT_ROLES_OUTPUT: &str = "mind: deepseek/deepseek-v4-flash/high default\n\
     drone: deepseek/deepseek-v4-flash/high default\n\
     special_circumstances: zai/glm-5.3-flashx/high default\n";

fn default_model_roles_value() -> Value {
    json!({
        "mind": {"provider": "deepseek", "modelId": "deepseek-v4-flash", "thinkingLevel": "high"},
        "drone": {"provider": "deepseek", "modelId": "deepseek-v4-flash", "thinkingLevel": "high"},
        "specialCircumstances": {"provider": "zai", "modelId": "glm-5.3-flashx", "thinkingLevel": "high"},
    })
}

// ---------------------------------------------------------------------------
// Process-wide tracing capture for OMP stderr redaction assertions
// ---------------------------------------------------------------------------

/// Captures every tracing event emitted inside this test binary so the OMP
/// stderr redaction path (which logs through `tracing`) can be asserted.
/// Each captured record keeps its serialized field text plus the emitting
/// macro's `message` field value, so tests can prove which event carried a
/// probe line instead of relying on tag uniqueness alone. Capture state is a
/// mutex-guarded buffer notified through a condition variable; parallel tests
/// share the one global subscriber and isolate their own events with unique
/// probe tags rather than racing over the buffer.
mod trace_capture {
    use std::fmt;
    use std::sync::{Condvar, LazyLock, Mutex};
    use std::time::{Duration, Instant};

    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Metadata, Subscriber};

    /// One captured tracing event: the serialized `name=value` field text
    /// plus the `message` field the emitting macro supplied, when any. A
    /// format-string message such as `"OMP child stderr"` reaches the visit
    /// as `fmt::Arguments` through [`Visit::record_debug`], whose `Debug`
    /// rendering is exactly the message text captured here.
    #[derive(Clone)]
    pub struct CapturedEvent {
        pub message: Option<String>,
        pub text: String,
    }

    struct CaptureVisitor {
        text: String,
        message: Option<String>,
    }

    impl Visit for CaptureVisitor {
        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            use std::fmt::Write as _;
            if field.name() == "message" {
                // The tracing macro delivers the implicit format-string
                // message field as `fmt::Arguments`; its `Debug` rendering
                // is the plain message text (no quoting or escapes).
                self.message = Some(format!("{value:?}"));
            }
            let _ = write!(self.text, "{}={:?} ", field.name(), value);
        }

        fn record_str(&mut self, field: &Field, value: &str) {
            use std::fmt::Write as _;
            if field.name() == "message" {
                self.message = Some(value.to_string());
            }
            let _ = write!(self.text, "{}={} ", field.name(), value);
        }
    }

    struct CaptureSubscriber;

    static CAPTURED: LazyLock<Mutex<Vec<CapturedEvent>>> = LazyLock::new(|| Mutex::new(Vec::new()));
    static CAPTURED_NOTIFY: LazyLock<Condvar> = LazyLock::new(Condvar::new);
    static CAPTURE_INSTALL: LazyLock<()> = LazyLock::new(|| {
        let _ = tracing::subscriber::set_global_default(CaptureSubscriber);
    });

    /// Process-wide captured tracing events for this test binary.
    pub fn captured_events() -> &'static Mutex<Vec<CapturedEvent>> {
        &CAPTURED
    }

    /// Installs the capture subscriber once per process.
    pub fn install() {
        LazyLock::force(&CAPTURE_INSTALL);
    }

    fn joined_text(events: &[CapturedEvent]) -> String {
        let mut joined = String::new();
        for event in events {
            joined.push_str(&event.text);
            joined.push('\n');
        }
        joined
    }

    /// A snapshot of every captured tracing event field text recorded so far.
    pub fn snapshot() -> String {
        joined_text(&captured_events().lock().expect("captured log lock"))
    }

    /// Blocks on a condition variable until one captured event's serialized
    /// fields contain `needle`, returning that full event record. Completion
    /// is event-driven through the subscriber notify; the timeout exists only
    /// to fail loudly, never to poll or paper over races.
    pub fn wait_for_event(timeout: Duration, needle: &str) -> CapturedEvent {
        let deadline = Instant::now() + timeout;
        let mut captured = captured_events().lock().expect("captured log lock");
        loop {
            if let Some(event) = captured.iter().find(|event| event.text.contains(needle)) {
                return event.clone();
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                panic!(
                    "timed out waiting for a captured event containing {needle:?}: {}",
                    joined_text(&captured)
                );
            };
            let (next, _) = CAPTURED_NOTIFY
                .wait_timeout(captured, remaining)
                .expect("captured log wait");
            captured = next;
        }
    }

    impl Subscriber for CaptureSubscriber {
        fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _attributes: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _span: &Id, _values: &Record<'_>) {}

        fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

        fn event(&self, event: &Event<'_>) {
            let mut visitor = CaptureVisitor {
                text: String::new(),
                message: None,
            };
            event.record(&mut visitor);
            if let Ok(mut captured) = captured_events().lock() {
                captured.push(CapturedEvent {
                    message: visitor.message,
                    text: visitor.text,
                });
            }
            CAPTURED_NOTIFY.notify_all();
        }

        fn enter(&self, _span: &Id) {}

        fn exit(&self, _span: &Id) {}
    }
}

// ---------------------------------------------------------------------------
// Injected clocks
// ---------------------------------------------------------------------------

/// Fixed epoch-millisecond instant behind every injected clock in this suite
/// so durable timestamps are deterministic literals.
const INJECTED_NOW_MS: i64 = 1_700_000_000_000;

/// Hand-advanced [`TurnRetryClock`] for scheduling proofs: waiters observe
/// exactly when the injected time crosses a scheduled instant.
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

/// Constant [`SessionClock`] so usage ledger rows carry a deterministic
/// creation instant.
struct FixedSessionClock(i64);

impl SessionClock for FixedSessionClock {
    fn now_unix_ms(&self) -> Result<i64, SessionClockError> {
        Ok(self.0)
    }
}

// ---------------------------------------------------------------------------
// Agent Session worker over the scripted OMP stand-in
// ---------------------------------------------------------------------------

const SESSION_ID: &str = "018f0000-0000-7000-8000-00000000e88a";
const USER_MESSAGE_ID: &str = "msg-user-e2e";
const ASSISTANT_MESSAGE_ID: &str = "msg-assistant-e2e";
const PROMPT_TEXT: &str = "recover this turn";
const OMP_STANDIN_VERSION: &str = "18.12.6";
/// Secrets embedded in the stand-in stderr probe line; the adapter must
/// replace all three with `[redacted]` before any log surface sees them.
const BEARER_SENTINEL: &str = "tes88-bearer-sentinel-4e9a";
const API_KEY_SENTINEL: &str = "tes88-apikey-sentinel-c1d5";

/// Per-test unique markers embedded in the stand-in stderr probe line. Each
/// test finds its own captured `OMP child stderr` tracing event by its tag,
/// so parallel tests sharing the process-wide capture subscriber cannot
/// satisfy or contaminate each other's redaction assertions.
const RATE_LIMITED_STDERR_PROBE_TAG: &str = "tes88-rate-limited-stderr-probe-7f3a9c";
const TRANSIENT_STDERR_PROBE_TAG: &str = "tes88-transient-stderr-probe-b2c48d";
const HTTP_CARD_ANSWER_STDERR_PROBE_TAG: &str = "tes88-http-card-answer-stderr-probe-c91f57";

/// Observation window for the next normalized session event. The scripted
/// flow settles in milliseconds; the wide window is deliberate headroom for
/// loaded runners rather than a calibration target. Historical loaded-runner
/// failures were not late event delivery: the automatic-retry dispatcher
/// could be preempted between recording its call and enqueueing the worker
/// command, starving a `NextEvent` inside this wait for the full window
/// (fixed by dispatching before recording in `RetryControlBridge`).
const NEXT_EVENT_TIMEOUT_MS: u64 = 60_000;

/// Outer guard on one worker-mailbox request/reply round trip. Kept strictly
/// larger than [`NEXT_EVENT_TIMEOUT_MS`] so a genuinely wedged worker still
/// fails loudly while the inner bounded waits keep their full window.
const WORKER_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

enum WorkerRequest {
    WriteScenario { scenario: Value },
    Prompt { text: String },
    RetryLastTurn,
    NextEvent,
    Paths,
    Dispose,
}

#[derive(Debug)]
enum WorkerResponse {
    Done,
    Failed(String),
    Event(Option<SessionEvent>),
    Paths {
        home: PathBuf,
        transcript: PathBuf,
        observation: PathBuf,
    },
}

struct WorkerCommand {
    request: WorkerRequest,
    reply: std::sync::mpsc::Sender<WorkerResponse>,
}

/// Cheaply cloneable handle onto the Session worker mailbox, usable from the
/// Hub effect executor and retry control bridges running on other threads.
#[derive(Clone)]
struct WorkerSender(std::sync::mpsc::Sender<WorkerCommand>);

impl WorkerSender {
    fn retry_last_turn(&self) -> Result<(), String> {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        self.0
            .send(WorkerCommand {
                request: WorkerRequest::RetryLastTurn,
                reply: reply_tx,
            })
            .map_err(|_| "session worker stopped before the retry command".to_string())?;
        match reply_rx.recv_timeout(WORKER_REQUEST_TIMEOUT) {
            Ok(WorkerResponse::Done) => Ok(()),
            Ok(WorkerResponse::Failed(error)) => Err(error),
            Ok(other) => Err(format!("unexpected retry response: {other:?}")),
            Err(error) => Err(format!("retry did not complete: {error}")),
        }
    }
}

/// Owns one real `tessik-agent::Session` on a dedicated thread. `Session`
/// borrows the keychain and is not `Send`, so the worker thread holds both
/// and exposes prompt/retry/event/path operations through channels.
struct SessionWorker {
    sender: WorkerSender,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl SessionWorker {
    fn spawn(
        sender: WorkerSender,
        inbox: std::sync::mpsc::Receiver<WorkerCommand>,
        tessik_home: PathBuf,
        keychain: Arc<dyn Keychain + Send + Sync>,
        ledger: Arc<Store>,
        usage_recorder: Box<dyn UsageRecorder>,
    ) -> Self {
        let handle = std::thread::spawn(move || {
            let ledger_seam: Arc<dyn tessik_core::SessionLedger> = ledger;
            let mut session = Session::open(
                SessionRequest::new(
                    &tessik_home,
                    SESSION_ID,
                    SessionProfile::mind(),
                    SessionModel::new(
                        Provider::Deepseek,
                        "deepseek-v4-flash",
                        ThinkingLevel::High.as_str(),
                    )
                    .expect("e2e session model"),
                    "You are the Tessik end-to-end acceptance Mind.",
                    None,
                ),
                HostEnvironment::new("Tessik E2E", "e2e@tessik.test", "Tessik E2E"),
                VerifiedOmpBinary {
                    path: sibling_binary("tessik-omp-standin"),
                    version: OMP_STANDIN_VERSION.to_string(),
                    capabilities: OmpCapabilities {
                        native_mid_turn_steering: true,
                    },
                },
                &*keychain,
                Vec::new(),
                Arc::new(E2ENoopHostTools {
                    scope: HostToolScope::Mind,
                }),
                ledger_seam,
                RpcLimits::default(),
            )
            .expect("open e2e session");
            session.set_usage_recorder(usage_recorder);
            while let Ok(command) = inbox.recv() {
                let stopping = matches!(command.request, WorkerRequest::Dispose);
                let response = match command.request {
                    WorkerRequest::WriteScenario { scenario } => {
                        match write_standin_scenario(&session, &scenario) {
                            Ok(()) => WorkerResponse::Done,
                            Err(error) => WorkerResponse::Failed(error),
                        }
                    }
                    WorkerRequest::Prompt { text } => match session.prompt(&text) {
                        Ok(()) => WorkerResponse::Done,
                        Err(error) => WorkerResponse::Failed(error.to_string()),
                    },
                    WorkerRequest::RetryLastTurn => match session.retry_last_turn() {
                        Ok(()) => WorkerResponse::Done,
                        Err(error) => WorkerResponse::Failed(error.to_string()),
                    },
                    WorkerRequest::NextEvent => {
                        match session.next_event(Duration::from_millis(NEXT_EVENT_TIMEOUT_MS)) {
                            Ok(event) => WorkerResponse::Event(Some(event)),
                            Err(tessik_agent::SessionEventError::Timeout { .. }) => {
                                WorkerResponse::Event(None)
                            }
                            Err(error) => WorkerResponse::Failed(error.to_string()),
                        }
                    }
                    WorkerRequest::Paths => {
                        let paths = session.prepared().paths();
                        WorkerResponse::Paths {
                            home: paths.home.clone(),
                            transcript: paths.transcript_path.clone(),
                            observation: paths.home.join("standin-observation.json"),
                        }
                    }
                    WorkerRequest::Dispose => {
                        session.dispose();
                        WorkerResponse::Done
                    }
                };
                let _ = command.reply.send(response);
                if stopping {
                    break;
                }
            }
        });
        Self {
            sender,
            handle: Some(handle),
        }
    }

    fn request(&self, request: WorkerRequest, label: &str) -> WorkerResponse {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        self.sender
            .0
            .send(WorkerCommand {
                request,
                reply: reply_tx,
            })
            .unwrap_or_else(|_| panic!("session worker stopped before {label}"));
        reply_rx
            .recv_timeout(WORKER_REQUEST_TIMEOUT)
            .unwrap_or_else(|error| panic!("session worker {label} timed out: {error}"))
    }

    /// Consume the next normalized Session event within the bounded window
    /// from [`NEXT_EVENT_TIMEOUT_MS`]. Slow turns buffer their events and
    /// deliver them late under load, so the window only needs headroom; the
    /// asserted event stream itself is unchanged.
    fn next_event(&self) -> SessionEvent {
        match self.request(WorkerRequest::NextEvent, "next event") {
            WorkerResponse::Event(Some(event)) => event,
            other => panic!("expected another session event, got {other:?}"),
        }
    }

    fn paths(&self) -> (PathBuf, PathBuf, PathBuf) {
        match self.request(WorkerRequest::Paths, "paths") {
            WorkerResponse::Paths {
                home,
                transcript,
                observation,
            } => (home, transcript, observation),
            other => panic!("expected session paths, got {other:?}"),
        }
    }

    fn dispose(&mut self) {
        if self.handle.is_none() {
            return;
        }
        let _ = self.request(WorkerRequest::Dispose, "dispose");
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SessionWorker {
    fn drop(&mut self) {
        // Best-effort teardown so a failed assertion never leaves the
        // stand-in child process running.
        let (reply_tx, _reply_rx) = std::sync::mpsc::channel();
        let _ = self.sender.0.send(WorkerCommand {
            request: WorkerRequest::Dispose,
            reply: reply_tx,
        });
    }
}

/// No-op host tool handler for the Mind Session under test; the acceptance
/// flow exercises no host tool calls.
struct E2ENoopHostTools {
    scope: HostToolScope,
}

impl HostToolHandler for E2ENoopHostTools {
    fn scope(&self) -> &HostToolScope {
        &self.scope
    }

    fn handle(&self, _call: &HostToolCall) -> Result<Value, HostToolRefusal> {
        Ok(json!({}))
    }
}

fn write_standin_scenario(session: &Session<'_>, scenario: &Value) -> Result<(), String> {
    let path = session
        .prepared()
        .paths()
        .home
        .join("standin-scenario.json");
    let bytes = serde_json::to_vec(scenario).map_err(|error| error.to_string())?;
    std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Hub effect and retry-control bridges onto the Session worker
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedHandlerCall {
    effect: &'static str,
    cutoff_id: Option<String>,
    session_id: Option<String>,
}

/// Shared [`HostEffectHandler`] and [`HostEffectExecutor`] implementation:
/// records every gate call and committed plan, and executes committed
/// `RetryTurn` plans by driving the real Session worker's `retry_last_turn`.
struct EffectBridge {
    handler_calls: Mutex<Vec<RecordedHandlerCall>>,
    executor_plans: Mutex<Vec<CardEffectExecutionPlan>>,
    worker: WorkerSender,
}

impl EffectBridge {
    fn new(worker: WorkerSender) -> Self {
        Self {
            handler_calls: Mutex::new(Vec::new()),
            executor_plans: Mutex::new(Vec::new()),
            worker,
        }
    }

    fn record(&self, effect: &'static str, context: &HostEffectContext) {
        self.handler_calls
            .lock()
            .expect("lock handler calls")
            .push(RecordedHandlerCall {
                effect,
                cutoff_id: context.cutoff.as_ref().map(|cutoff| cutoff.id.clone()),
                session_id: context.session.as_ref().map(|session| session.id.clone()),
            });
    }

    fn handler_calls(&self) -> Vec<RecordedHandlerCall> {
        self.handler_calls
            .lock()
            .expect("lock handler calls")
            .clone()
    }

    fn executor_plans(&self) -> Vec<CardEffectExecutionPlan> {
        self.executor_plans
            .lock()
            .expect("lock executor plans")
            .clone()
    }
}

impl HostEffectHandler for EffectBridge {
    fn open_provider_settings(
        &self,
        _effect: &CardEffectOpenProviderSettings,
        context: &HostEffectContext,
    ) -> Result<(), HostEffectError> {
        self.record("open_provider_settings", context);
        Ok(())
    }

    fn retry_turn(
        &self,
        _effect: &CardEffectRetryTurn,
        context: &HostEffectContext,
    ) -> Result<(), HostEffectError> {
        self.record("retry_turn", context);
        Ok(())
    }

    fn use_other_provider(
        &self,
        _effect: &CardEffectUseOtherProvider,
        context: &HostEffectContext,
    ) -> Result<(), HostEffectError> {
        self.record("use_other_provider", context);
        Ok(())
    }

    fn start_new_session(
        &self,
        _effect: &tessik_contract::CardEffectStartNewSession,
        _context: &HostEffectContext,
    ) -> Result<tessik_core::PreparedNewSession, HostEffectError> {
        Err(HostEffectError::new(
            "start_new_session is outside this acceptance flow",
        ))
    }
}

impl HostEffectExecutor for EffectBridge {
    fn execute(&self, plan: &CardEffectExecutionPlan) -> Result<(), HostEffectError> {
        self.executor_plans
            .lock()
            .expect("lock executor plans")
            .push(plan.clone());
        match plan {
            CardEffectExecutionPlan::RetryTurn { session_id } => {
                if session_id != SESSION_ID {
                    return Err(HostEffectError::new(
                        "retry plan targets an unexpected session",
                    ));
                }
                self.worker.retry_last_turn().map_err(HostEffectError::new)
            }
            other => Err(HostEffectError::new(format!(
                "committed plan requires unsupported execution: {other:?}"
            ))),
        }
    }
}

/// [`TurnRetryControl`] bridge driving the real Session worker's
/// `retry_last_turn` and recording each completed dispatch.
struct RetryControlBridge {
    calls: Mutex<Vec<String>>,
    calls_changed: watch::Sender<usize>,
    worker: WorkerSender,
}

impl RetryControlBridge {
    fn new(worker: WorkerSender) -> Self {
        let (calls_changed, _receiver) = watch::channel(0usize);
        Self {
            calls: Mutex::new(Vec::new()),
            calls_changed,
            worker,
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("lock control calls").clone()
    }

    /// Blocks until at least `expected` retry-control calls were recorded.
    /// A call is recorded only after the Session worker finished processing
    /// the matching command, so once this returns, further worker requests
    /// are guaranteed to be ordered behind every fired retry.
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

    fn record(&self, call: String) {
        let count = {
            let mut calls = self.calls.lock().expect("lock control calls");
            calls.push(call);
            calls.len()
        };
        self.calls_changed.send_replace(count);
    }
}

impl TurnRetryControl for RetryControlBridge {
    fn retry_last_turn(&self, session_id: &str) -> Result<(), TurnRetryControlError> {
        // Dispatch to the Session worker first, then record. Recording wakes
        // the test's `wait_for_calls`, and the worker mailbox is a
        // single-consumer FIFO: if the call were recorded before enqueueing,
        // a dispatcher preempted in that window would let the test's
        // `NextEvent` overtake the retry in the queue, and the worker would
        // then block inside `next_event` waiting for frames only the
        // unprocessed retry command can produce (the TES-91 smoke flake: a
        // full-window `Event(None)` under load). With this order a recorded
        // call always means the worker already processed the command, so
        // every later `NextEvent` is strictly ordered behind it.
        let dispatched = self.worker.retry_last_turn();
        self.record(format!("retry:{session_id}"));
        dispatched.map_err(|_| TurnRetryControlError::CommandFailed)
    }

    fn compact(&self, session_id: &str) -> Result<(), TurnRetryControlError> {
        self.record(format!("compact:{session_id}"));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Scripted stand-in scenarios and expected normalized events
// ---------------------------------------------------------------------------

fn emit(frame: Value) -> Value {
    json!({"op": "emit", "frame": frame})
}

fn expected_event(value: Value) -> SessionEvent {
    serde_json::from_value(value).expect("expected contract event literal")
}

fn busy_event() -> SessionEvent {
    expected_event(json!({"type": "session_status", "content": {"state": "busy"}}))
}

fn idle_event() -> SessionEvent {
    expected_event(json!({"type": "session_status", "content": {"state": "idle"}}))
}

fn expected_user_message() -> SessionEvent {
    expected_event(json!({
        "type": "user_message",
        "content": {
            "messageId": USER_MESSAGE_ID,
            "text": PROMPT_TEXT,
            "steering": false,
        },
    }))
}

fn expected_rate_limited_failure() -> SessionEvent {
    expected_event(json!({
        "type": "turn_failed",
        "content": {
            "messageId": USER_MESSAGE_ID,
            "stopReason": "error",
            "errorStatus": 429,
            "errorId": 524288,
            "retryable": true,
            "errorMessage": "usage limit reached",
        },
    }))
}

fn expected_transient_failure() -> SessionEvent {
    expected_event(json!({
        "type": "turn_failed",
        "content": {
            "messageId": USER_MESSAGE_ID,
            "stopReason": "error",
            "errorId": 131072,
            "retryable": true,
            "errorMessage": "transient network failure",
        },
    }))
}

fn expected_assistant_recovery() -> SessionEvent {
    expected_event(json!({
        "type": "assistant_message",
        "content": {
            "messageId": ASSISTANT_MESSAGE_ID,
            "blocks": [{"type": "text", "content": {"text": "Recovered."}}],
            "usage": {
                "inputTokens": 120,
                "outputTokens": 30,
                "cacheReadTokens": 0,
                "cacheWriteTokens": 0,
                "totalTokens": 150,
            },
            "stopReason": "stop",
        },
    }))
}

/// First batch: a persisted user turn followed by a typed 429 / usage-limit
/// adapter failure, plus a stderr probe line carrying the loaded provider key,
/// credential header patterns, and the calling test's unique probe tag for
/// redaction capture.
fn rate_limited_scenario(stderr_probe_tag: &str) -> Value {
    json!({
        "getState": {"statefulTools": true, "builtinTools": []},
        "onCommandSequence": {"prompt": [
            [
                {"op": "emitStderr", "line": format!(
                    "provider key {DEEPSEEK_KEY} Authorization: Bearer {BEARER_SENTINEL} \
                     api-key={API_KEY_SENTINEL} probe={stderr_probe_tag}"
                )},
                emit(json!({"type": "turn_start"})),
                emit(json!({
                    "type": "message_end",
                    "messageId": USER_MESSAGE_ID,
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": PROMPT_TEXT}],
                    },
                })),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-wire-fail",
                    "status": "error",
                    "error": {
                        "stopReason": "error",
                        "errorStatus": 429,
                        "errorId": 524288,
                        "retryable": true,
                        "errorMessage": "usage limit reached",
                    },
                    "sessionSettled": true,
                })),
            ],
            [
                emit(json!({"type": "turn_start"})),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-user-duplicate",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": PROMPT_TEXT}],
                    },
                })),
                emit(json!({
                    "type": "message_end",
                    "messageId": ASSISTANT_MESSAGE_ID,
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "Recovered."}],
                        "provider": "deepseek",
                        "model": "deepseek-v4-flash",
                        "usage": {
                            "input": 120,
                            "output": 30,
                            "cacheRead": 0,
                            "cacheWrite": 0,
                            "totalTokens": 150,
                        },
                        "stopReason": "stop",
                    },
                })),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-wire-retry",
                    "status": "success",
                    "sessionSettled": true,
                })),
            ],
        ]},
    })
}

/// Same shape as the rate-limited scenario but classified `NetworkTransient`
/// by the typed failure fields alone (errorId 131072, no errorStatus).
fn transient_scenario(stderr_probe_tag: &str) -> Value {
    let mut scenario = rate_limited_scenario(stderr_probe_tag);
    let sequence = scenario["onCommandSequence"]["prompt"]
        .as_array_mut()
        .expect("prompt batches");
    let first_batch = sequence[0].as_array_mut().expect("first batch");
    // Replace the failing prompt_result frame with the transient variant.
    let last = first_batch.len() - 1;
    first_batch[last] = emit(json!({
        "type": "prompt_result",
        "messageId": "msg-wire-fail",
        "status": "error",
        "error": {
            "stopReason": "error",
            "errorId": 131072,
            "retryable": true,
            "errorMessage": "transient network failure",
        },
        "sessionSettled": true,
    }));
    scenario
}

fn transcript_events(path: &Path) -> Vec<SessionEvent> {
    let contents = std::fs::read_to_string(path).expect("read transcript");
    contents
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str::<SessionEvent>(line).expect("transcript line event"))
        .collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn available_key_state() -> ProviderKeyState {
    ProviderKeyState {
        configured: true,
        keychain_unavailable: false,
        verification: ProviderVerification::Verified,
    }
}

/// Maps one observed normalized turn failure onto the cut-off service input.
///
/// The raw adapter fields come straight off the `SessionEvent::TurnFailed`
/// the Session worker reported, so normalization drift breaks this suite
/// instead of passing silently against hand-built literals. Role, provider,
/// scope, clock, and key state are facts of this harness environment rather
/// than adapter facts, and stay harness-supplied.
fn failed_cutoff_input(
    observed: &SessionEvent,
    role: ModelRole,
    provider: Provider,
    key_state: ProviderKeyState,
) -> FailedTurnCutoffInput {
    let SessionEvent::TurnFailed(failure) = observed else {
        panic!("expected the observed failure to be turn_failed, got {observed:?}");
    };
    assert!(
        failure.message_id.is_some(),
        "the cut-off input attributes the failure to the persisted user message: {observed:?}"
    );
    assert!(
        !failure.stop_reason.is_empty(),
        "a failed turn carries its raw stop reason: {observed:?}"
    );
    FailedTurnCutoffInput {
        role,
        provider,
        session_id: SESSION_ID.to_string(),
        project_id: None,
        task_id: None,
        drone_id: None,
        stop_reason: failure.stop_reason.clone(),
        error_status: failure.error_status,
        error_id: failure.error_id.map(u64::from),
        retryable: failure.retryable,
        failed_message_id: failure.message_id.clone(),
        key_state,
        created_at_ms: INJECTED_NOW_MS,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_model_role_get_set_clear_flow_with_events_and_v1_refusals() {
    let env = TestEnv::new().await;
    let port = env.hub.port;

    // Defaults project the built-in chat assignments with no overrides.
    let output = env.run_cli(&["settings", "roles", "get"]);
    assert_cli_ok(&output, DEFAULT_ROLES_OUTPUT);
    assert_absent(&output.stdout, TOKEN, "roles get stdout");
    assert_absent(&output.stderr, TOKEN, "roles get stderr");

    let snapshot = get_json(port, "/api/snapshot");
    assert_eq!(
        snapshot["settings"]["modelRoles"],
        default_model_roles_value()
    );
    assert_eq!(snapshot["settings"]["modelRoleOverrides"], json!({}));

    // Setting a chat-role override with an explicit thinking level persists
    // the sparse override and emits one typed model_role_changed event.
    let output = env.run_cli(&[
        "settings",
        "roles",
        "set",
        "drone",
        "deepseek",
        "deepseek-reasoner",
        "low",
    ]);
    assert_cli_ok(&output, "drone: deepseek/deepseek-reasoner/low\n");

    let snapshot = get_json(port, "/api/snapshot");
    assert_eq!(
        snapshot["settings"]["modelRoleOverrides"]["drone"],
        json!({"provider": "deepseek", "modelId": "deepseek-reasoner", "thinkingLevel": "low"})
    );
    assert_eq!(
        snapshot["settings"]["modelRoles"]["drone"],
        json!({"provider": "deepseek", "modelId": "deepseek-reasoner", "thinkingLevel": "low"})
    );
    let persisted = common::model_roles_setting(&env.store).expect("persisted model_roles");
    assert_eq!(
        persisted["drone"],
        json!({"provider": "deepseek", "modelId": "deepseek-reasoner", "thinkingLevel": "low"})
    );

    let output = env.run_cli(&["settings", "roles", "get"]);
    assert_cli_ok(
        &output,
        "mind: deepseek/deepseek-v4-flash/high default\n\
         drone: deepseek/deepseek-reasoner/low override\n\
         special_circumstances: zai/glm-5.3-flashx/high default\n",
    );

    // Clearing restores the built-in assignment and drops the override.
    let output = env.run_cli(&["settings", "roles", "clear", "drone"]);
    assert_cli_ok(&output, "drone: cleared\n");
    let snapshot = get_json(port, "/api/snapshot");
    assert_eq!(snapshot["settings"]["modelRoleOverrides"], json!({}));
    assert_eq!(
        snapshot["settings"]["modelRoles"],
        default_model_roles_value()
    );

    let events = env
        .store
        .events(&EventsQuery {
            limit: 100,
            ..EventsQuery::default()
        })
        .expect("events");
    let types: Vec<&str> = events
        .iter()
        .map(|event| event.event_type.as_str())
        .collect();
    assert_eq!(
        types,
        vec![EVENT_MODEL_ROLE_CHANGED, EVENT_MODEL_ROLE_CHANGED]
    );
    assert_eq!(
        events[0].payload.fields.get("role"),
        Some(&json!(ModelRole::Drone.as_str()))
    );
    assert_eq!(
        events[0].payload.fields.get("provider"),
        Some(&json!(Provider::Deepseek.as_str()))
    );
    assert_eq!(
        events[0].payload.fields.get("modelId"),
        Some(&json!("deepseek-reasoner"))
    );
    assert_eq!(
        events[0].payload.fields.get("thinkingLevel"),
        Some(&json!(ThinkingLevel::Low.as_str()))
    );
    // A cleared override carries only the role.
    assert_eq!(events[1].payload.fields.len(), 1);
    assert_eq!(
        events[1].payload.fields.get("role"),
        Some(&json!(ModelRole::Drone.as_str()))
    );

    // V1 refusals: local_jev is not a chat provider and sub_mind has no
    // overrides; every refusal is typed and leaves Record state untouched.
    let before = get_json(port, "/api/snapshot");
    let before_events = event_types(&env.store);
    let refusals: Vec<Vec<&str>> = vec![
        vec!["settings", "roles", "set", "mind", "local_jev"],
        vec![
            "settings",
            "roles",
            "set",
            "special_circumstances",
            "local_jev",
            "glm-test",
            "high",
        ],
        vec![
            "settings",
            "roles",
            "set",
            "sub_mind",
            "local_jev",
            "jev-1.14",
        ],
        vec!["settings", "roles", "clear", "sub_mind"],
    ];
    for args in refusals {
        let output = env.run_cli(&args);
        assert_eq!(output.status.code(), Some(1), "args {args:?}");
        assert!(stdout_of(&output).is_empty(), "args {args:?}");
        assert_eq!(
            stderr_of(&output),
            "invalid_command: command was refused\n",
            "args {args:?}"
        );
        assert_absent(&output.stderr, TOKEN, "refusal stderr");
    }
    let after = get_json(port, "/api/snapshot");
    assert_eq!(after, before, "refusals mutated the snapshot");
    assert_eq!(
        event_types(&env.store),
        before_events,
        "refusals emitted events"
    );

    // Raw wire-byte sweep: the served snapshot never echoes the bearer token.
    let final_snapshot = http_request(port, "GET", "/api/snapshot", Some(TOKEN), None);
    assert_eq!(final_snapshot.status, 200);
    assert_absent(&final_snapshot.raw, TOKEN, "snapshot raw response");

    env.hub.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_provider_key_save_verify_remove_flow_with_exact_requests_and_sanitized_status() {
    let env = TestEnv::new().await;
    let port = env.hub.port;
    let mut surfaces: Vec<String> = Vec::new();

    // Sanitized initial status: both chat providers unconfigured and
    // unverified, projected in canonical order with no other entries.
    let output = env.run_cli(&["provider", "status"]);
    assert_cli_ok(
        &output,
        "deepseek: configured=no verification=unverified\n\
         zai: configured=no verification=unverified\n",
    );
    surfaces.push(stdout_of(&output));
    surfaces.push(stderr_of(&output));
    let snapshot = get_json(port, "/api/snapshot");
    assert_eq!(
        snapshot["settings"]["providerStatus"],
        json!([
            {"provider": "deepseek", "configured": false, "verification": "unverified"},
            {"provider": "zai", "configured": false, "verification": "unverified"},
        ])
    );

    // Saving the DeepSeek key reads it from stdin only, verifies it through
    // the injected transport with the exact allowlisted request shape, and
    // reports the sanitized verified status.
    let output = env.run_cli_with_stdin(
        ["provider", "key", "save", "deepseek"].as_slice(),
        &format!("{DEEPSEEK_KEY}\n"),
    );
    assert_cli_ok(&output, "deepseek: configured=yes verification=verified\n");
    surfaces.push(stdout_of(&output));
    surfaces.push(stderr_of(&output));

    let captures = env.transport.captures();
    assert_eq!(captures.len(), 1);
    assert_eq!(
        captures[0],
        CapturedVerification {
            method: "GET".to_string(),
            url: "https://api.deepseek.com/models".to_string(),
            auth_header_name: "authorization".to_string(),
            auth_header_prefix: "Bearer ".to_string(),
            auth_header_value: format!("Bearer {DEEPSEEK_KEY}"),
            non_secret_headers: Vec::new(),
            timeout: Duration::from_secs(10),
            max_discarded_body_bytes: 16 * 1024,
            follows_redirects: false,
            validates_certificates: true,
            uses_proxy_override: false,
        }
    );

    let snapshot = get_json(port, "/api/snapshot");
    assert_eq!(
        snapshot["settings"]["providerStatus"],
        json!([
            {"provider": "deepseek", "configured": true, "verification": "verified"},
            {"provider": "zai", "configured": false, "verification": "unverified"},
        ])
    );

    // A rejected z.AI save keeps the key configured while recording the
    // rejection, and the x-api-key request carries the Anthropic version
    // header without any secret beyond the auth header itself.
    env.transport.push(Ok(401));
    let output = env.run_cli_with_stdin(
        ["provider", "key", "save", "zai"].as_slice(),
        &format!("{ZAI_KEY}\n"),
    );
    assert_cli_ok(&output, "zai: configured=yes verification=rejected\n");
    surfaces.push(stdout_of(&output));
    surfaces.push(stderr_of(&output));

    let captures = env.transport.captures();
    assert_eq!(captures.len(), 2);
    assert_eq!(
        captures[1],
        CapturedVerification {
            method: "GET".to_string(),
            url: "https://api.z.ai/api/anthropic/v1/models".to_string(),
            auth_header_name: "x-api-key".to_string(),
            auth_header_prefix: String::new(),
            auth_header_value: ZAI_KEY.to_string(),
            non_secret_headers: vec![("anthropic-version".to_string(), "2023-06-01".to_string())],
            timeout: Duration::from_secs(10),
            max_discarded_body_bytes: 16 * 1024,
            follows_redirects: false,
            validates_certificates: true,
            uses_proxy_override: false,
        }
    );

    // The rejected key is retained: re-verifying it produces the same
    // sanitized rejected status without dropping custody.
    env.transport.push(Ok(401));
    let output = env.run_cli(&["provider", "key", "verify", "zai"]);
    assert_cli_ok(&output, "zai: configured=yes verification=rejected\n");
    surfaces.push(stdout_of(&output));
    surfaces.push(stderr_of(&output));
    assert_eq!(
        env.keychain
            .load("zai")
            .expect("zai key retained")
            .expose_secret(),
        ZAI_KEY
    );

    // Removing the DeepSeek key erases custody and resets its status to
    // unconfigured/unverified while z.AI stays configured.
    let output = env.run_cli(&["provider", "key", "remove", "deepseek"]);
    assert_cli_ok(&output, "deepseek: configured=no verification=unverified\n");
    surfaces.push(stdout_of(&output));
    surfaces.push(stderr_of(&output));
    assert_eq!(
        env.keychain.load("deepseek").err(),
        Some(tessik_core::keychain::KeychainError::NotFound)
    );

    let output = env.run_cli(&["provider", "status"]);
    assert_cli_ok(
        &output,
        "deepseek: configured=no verification=unverified\n\
         zai: configured=yes verification=rejected\n",
    );
    surfaces.push(stdout_of(&output));
    surfaces.push(stderr_of(&output));

    // Durable events carry only sanitized status fields, in command order.
    let events = env
        .store
        .events(&EventsQuery {
            limit: 100,
            ..EventsQuery::default()
        })
        .expect("events");
    let types: Vec<&str> = events
        .iter()
        .map(|event| event.event_type.as_str())
        .collect();
    assert_eq!(
        types,
        vec![
            EVENT_PROVIDER_STATUS_CHANGED,
            EVENT_PROVIDER_STATUS_CHANGED,
            EVENT_PROVIDER_STATUS_CHANGED,
            EVENT_PROVIDER_STATUS_CHANGED,
        ]
    );
    let expected_payloads = [
        json!({"provider": "deepseek", "configured": true, "verification": "verified"}),
        json!({"provider": "zai", "configured": true, "verification": "rejected"}),
        json!({"provider": "zai", "configured": true, "verification": "rejected"}),
        json!({"provider": "deepseek", "configured": false, "verification": "unverified"}),
    ];
    for (event, expected) in events.iter().zip(expected_payloads.iter()) {
        // Each durable event carries exactly the three sanitized status
        // fields and never a key value, timestamp, or internal field.
        let mut keys: Vec<&str> = event.payload.fields.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["configured", "provider", "verification"]);
        assert_eq!(
            event.payload.fields.get("provider"),
            expected.get("provider")
        );
        assert_eq!(
            event.payload.fields.get("configured"),
            expected.get("configured")
        );
        assert_eq!(
            event.payload.fields.get("verification"),
            expected.get("verification")
        );
    }

    // local_jev has no V1 provider key command: the CLI refuses it before
    // touching the Hub, and no state changes.
    let before = get_json(port, "/api/snapshot");
    let before_events = event_types(&env.store);
    let output = env.run_cli(&["provider", "key", "save", "local_jev"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout_of(&output).is_empty());
    assert!(stderr_of(&output).starts_with("invalid_usage: usage: tessik-cli"));
    surfaces.push(stdout_of(&output));
    surfaces.push(stderr_of(&output));
    assert_eq!(get_json(port, "/api/snapshot"), before);
    assert_eq!(event_types(&env.store), before_events);
    assert_eq!(
        env.keychain.load("local_jev").err(),
        Some(tessik_core::keychain::KeychainError::NotFound)
    );

    // Secret sweep across every CLI surface captured so far, the raw bytes of
    // the served snapshot and events responses, and the Hub log files.
    for surface in &surfaces {
        assert_absent(surface.as_bytes(), DEEPSEEK_KEY, "CLI surface");
        assert_absent(surface.as_bytes(), ZAI_KEY, "CLI surface");
        assert_absent(surface.as_bytes(), TOKEN, "CLI surface");
    }
    let snapshot_response = http_request(port, "GET", "/api/snapshot", Some(TOKEN), None);
    assert_eq!(
        snapshot_response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&snapshot_response.body)
    );
    assert_absent(
        &snapshot_response.raw,
        DEEPSEEK_KEY,
        "snapshot raw response",
    );
    assert_absent(&snapshot_response.raw, ZAI_KEY, "snapshot raw response");
    assert_absent(&snapshot_response.raw, "local_jev", "snapshot raw response");
    assert_absent(&snapshot_response.raw, "checkedAt", "snapshot raw response");
    assert_absent(&snapshot_response.raw, "apiKey", "snapshot raw response");
    let events_response = http_request(port, "GET", "/api/events", Some(TOKEN), None);
    assert_eq!(
        events_response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&events_response.body)
    );
    assert_absent(&events_response.raw, DEEPSEEK_KEY, "events raw response");
    assert_absent(&events_response.raw, ZAI_KEY, "events raw response");
    common::assert_log_files_sanitized(
        &env.home.join("logs"),
        &[DEEPSEEK_KEY, ZAI_KEY, TOKEN],
        &["authorization", "x-api-key"],
        "provider key flow logs",
    );

    env.hub.stop().await;
}

fn expect_done(response: WorkerResponse, label: &str) {
    match response {
        WorkerResponse::Done => {}
        other => panic!("{label}: expected done, got {other:?}"),
    }
}

/// Save both provider keys through the CLI so the Session opens under full
/// custody context and child environment selection has something to exclude.
async fn save_both_provider_keys(env: &mut TestEnv) -> Vec<String> {
    let mut surfaces = Vec::new();
    let output = env.run_cli_with_stdin(
        ["provider", "key", "save", "deepseek"].as_slice(),
        &format!("{DEEPSEEK_KEY}\n"),
    );
    assert_cli_ok(&output, "deepseek: configured=yes verification=verified\n");
    surfaces.push(stdout_of(&output));
    surfaces.push(stderr_of(&output));
    let output = env.run_cli_with_stdin(
        ["provider", "key", "save", "zai"].as_slice(),
        &format!("{ZAI_KEY}\n"),
    );
    assert_cli_ok(&output, "zai: configured=yes verification=verified\n");
    surfaces.push(stdout_of(&output));
    surfaces.push(stderr_of(&output));
    surfaces
}

/// Open the real agent Session against the stand-in, run the scripted first
/// prompt to its typed failure, and classify it through the public cut-off
/// seam. Returns the worker plus the opened cut-off facts.
struct FailureWorld {
    worker: SessionWorker,
    cutoff_id: String,
    card_id: String,
}

async fn open_rate_limited_world(env: &mut TestEnv, stderr_probe_tag: &str) -> FailureWorld {
    // Usage ingestion runs through the Hub seam with a fixed clock so the
    // ledger row and its event carry deterministic timestamps.
    let usage_service = UsageIngestionService::new(env.store.clone(), env.publisher.clone())
        .with_clock(Arc::new(FixedSessionClock(INJECTED_NOW_MS)));
    let recorder = Box::new(HubUsageRecorder::new(
        usage_service,
        UsageAttribution::new(ModelRole::Mind, Provider::Deepseek, "deepseek-v4-flash"),
    ));
    let worker = env.spawn_session_worker(recorder);
    expect_done(
        worker.request(
            WorkerRequest::WriteScenario {
                scenario: rate_limited_scenario(stderr_probe_tag),
            },
            "write scenario",
        ),
        "write scenario",
    );
    expect_done(
        worker.request(
            WorkerRequest::Prompt {
                text: PROMPT_TEXT.to_string(),
            },
            "first prompt",
        ),
        "first prompt",
    );
    assert_eq!(worker.next_event(), busy_event());
    assert_eq!(worker.next_event(), expected_user_message());
    let observed_failure = worker.next_event();
    assert_eq!(observed_failure, expected_rate_limited_failure());
    // The settled first turn ends at the explicit terminal `idle` lifecycle
    // event: the stand-in persisted its observation before emitting these
    // frames, transcript appends and synchronous usage ingestion happen
    // before events become observable, and the scripted scenario sends no
    // further prompts, so nothing trails the terminal frame.
    assert_eq!(worker.next_event(), idle_event());

    let service = env.cutoff_service();
    let outcome = service
        .record_failed_turn(failed_cutoff_input(
            &observed_failure,
            ModelRole::Mind,
            Provider::Deepseek,
            available_key_state(),
        ))
        .await
        .expect("record failed turn")
        .expect("rate-limited cut-off opens");
    assert_eq!(outcome.cutoff.kind, CutoffKind::RateLimited);
    assert_eq!(outcome.cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(outcome.cutoff.session_id, SESSION_ID);
    assert_eq!(outcome.cutoff.error_status, Some(429));
    assert_eq!(outcome.cutoff.error_id.map(u64::from), Some(524288));
    assert_eq!(outcome.cutoff.retryable, Some(true));
    assert_eq!(
        outcome.cutoff.failed_message_id.as_deref(),
        Some(USER_MESSAGE_ID)
    );
    let card_id = outcome
        .cutoff
        .card_id
        .clone()
        .expect("linked recovery card");
    FailureWorld {
        worker,
        cutoff_id: outcome.cutoff.id,
        card_id,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rate_limited_failure_recovers_through_cli_card_answer_with_single_retry_and_usage_row() {
    trace_capture::install();
    let mut env = TestEnv::new().await;
    let port = env.hub.port;
    let mut surfaces = save_both_provider_keys(&mut env).await;

    // The boot config exists with default content and carries no V1-reserved
    // local JEV configuration.
    tessik_hub::config::ensure_config_file(&env.home).expect("ensure config file");
    let config_text = std::fs::read_to_string(env.home.join("config.toml")).expect("config.toml");
    assert!(!config_text.contains("local_jev"), "{config_text}");

    let FailureWorld {
        mut worker,
        cutoff_id,
        card_id,
    } = open_rate_limited_world(&mut env, RATE_LIMITED_STDERR_PROBE_TAG).await;

    // The Session projects paused with the open cut-off while recovery waits.
    let snapshot = get_json(port, "/api/snapshot");
    let session_entry = snapshot["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .find(|session| session["id"] == SESSION_ID)
        .cloned()
        .unwrap_or_else(|| panic!("missing e2e session: {snapshot}"));
    assert_eq!(session_entry["paused"], json!(true));
    assert_eq!(session_entry["openCutoff"]["id"], json!(cutoff_id));
    assert_eq!(session_entry["openCutoff"]["kind"], json!("rate_limited"));
    assert_eq!(session_entry["openCutoff"]["status"], json!("open"));

    // The recovery Card is host-authored with display-name prose and typed
    // effects: retry defaults, and z.AI is offered because its key exists.
    let card = env
        .store
        .card_by_id(&card_id)
        .expect("card lookup")
        .expect("card row");
    assert_eq!(card.author, CardAuthor::Host);
    assert_eq!(card.title, "DeepSeek is limiting requests");
    let revision = env
        .store
        .card_revision(&card.id, &card.current_revision_id)
        .expect("revision lookup")
        .expect("revision row");
    assert_eq!(
        revision.body,
        "The provider paused new work for now. You can try the turn again, or use \
         z.AI for this role."
    );
    assert_eq!(
        card.actions,
        vec![
            CardAction {
                id: "action_retry".to_string(),
                label: "Try again".to_string(),
                default: Some(true),
                danger: None,
                declines: None,
                effect: Some(CardEffect::RetryTurn(CardEffectRetryTurn {
                    cutoff_id: cutoff_id.clone(),
                })),
            },
            CardAction {
                id: "action_use_other_provider".to_string(),
                label: "Use z.AI".to_string(),
                default: None,
                danger: None,
                declines: None,
                effect: Some(CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
                    target_role: ModelRole::Mind,
                    provider: Provider::Zai,
                    cutoff_id: Some(cutoff_id.clone()),
                })),
            },
        ]
    );
    assert_eq!(
        event_types(&env.store),
        vec![
            EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            EVENT_CARD_CREATED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string(),
        ]
    );

    // Answering through the CLI commits the answer, gates the retry effect,
    // and executes exactly one committed RetryTurn plan against the Session.
    let output = env.run_cli(&["card", "answer", &card_id, "action_retry"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_of(&output));
    let stdout = stdout_of(&output);
    let prefix = format!("{card_id}: answered ");
    assert!(stdout.starts_with(&prefix), "{stdout}");
    let resolution_id = stdout
        .strip_prefix(&prefix)
        .and_then(|rest| rest.strip_suffix('\n'))
        .expect("resolution id line");
    assert!(!resolution_id.is_empty());
    surfaces.push(stdout);
    surfaces.push(stderr_of(&output));

    assert_eq!(
        env.effect_bridge.handler_calls(),
        vec![RecordedHandlerCall {
            effect: "retry_turn",
            cutoff_id: Some(cutoff_id.clone()),
            session_id: Some(SESSION_ID.to_string()),
        }]
    );
    assert_eq!(
        env.effect_bridge.executor_plans(),
        vec![CardEffectExecutionPlan::RetryTurn {
            session_id: SESSION_ID.to_string(),
        }]
    );

    // The retried turn recovers without duplicating the persisted user turn.
    assert_eq!(worker.next_event(), busy_event());
    assert_eq!(worker.next_event(), expected_assistant_recovery());
    assert_eq!(worker.next_event(), idle_event());

    let (_home, transcript_path, observation_path) = worker.paths();
    let persisted = transcript_events(&transcript_path);
    assert_eq!(
        persisted,
        vec![
            expected_user_message(),
            expected_rate_limited_failure(),
            expected_assistant_recovery(),
        ],
        "the retry must not duplicate the persisted user message"
    );
    let transcript_text = std::fs::read_to_string(&transcript_path).expect("transcript bytes");
    for forbidden in [
        "msg-wire-fail",
        "msg-wire-retry",
        "msg-user-duplicate",
        "\"type\":\"message_end\"",
        "\"type\":\"prompt_result\"",
        "\"type\":\"turn_start\"",
    ] {
        assert!(
            !transcript_text.contains(forbidden),
            "raw frame or wire id leaked into transcript: {forbidden}"
        );
    }

    // The stand-in observation proves child environment selection: only the
    // active provider key variable is injected, its hash matches, argv carries
    // no secret, and no observed env value exposes a key.
    let observation: Value =
        serde_json::from_slice(&std::fs::read(&observation_path).expect("read observation"))
            .expect("observation JSON");
    let env_keys: Vec<&str> = observation["envKeys"]
        .as_array()
        .expect("envKeys array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        env_keys.contains(&"DEEPSEEK_API_KEY"),
        "active provider key missing: {env_keys:?}"
    );
    // Exact equality: the child environment carries exactly one provider-key
    // entry, the active DeepSeek key hash, and no ZAI/OPENAI/ANTHROPIC or any
    // other `*_API_KEY` variable.
    assert_eq!(
        observation["envKeyHashes"],
        json!({"DEEPSEEK_API_KEY": sha256_hex(DEEPSEEK_KEY.as_bytes())}),
        "child provider-key env drifted from the single active key: {observation}"
    );
    let argv: Vec<&str> = observation["argv"]
        .as_array()
        .expect("argv array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for arg in &argv {
        assert!(!arg.contains(DEEPSEEK_KEY), "key in argv: {arg}");
        assert!(!arg.contains(ZAI_KEY), "key in argv: {arg}");
    }
    let env_values = observation["envValues"]
        .as_object()
        .expect("envValues object");
    assert!(
        !env_values.is_empty(),
        "expected benign env values observed"
    );
    for (name, value) in env_values {
        let text = value.as_str().unwrap_or_default();
        assert!(!text.contains(DEEPSEEK_KEY), "key in envValues {name}");
        assert!(!text.contains(ZAI_KEY), "key in envValues {name}");
    }
    let prompts: Vec<&Value> = observation["lifecycle"]["controlCommands"]
        .as_array()
        .expect("controlCommands array")
        .iter()
        .filter(|command| command["type"] == "prompt")
        .collect();
    assert_eq!(prompts.len(), 2, "exactly one retry prompt expected");
    assert_eq!(prompts[0]["message"], json!(PROMPT_TEXT));
    assert_eq!(prompts[1]["message"], json!(PROMPT_TEXT));

    // OMP stderr carrying the loaded key and credential header patterns is
    // captured only as `[redacted]` on this test's uniquely tagged probe
    // line; the scoped assertion is deterministic and cannot be satisfied by
    // another parallel test's events. The captured record must also carry the
    // `OMP child stderr` message identity, proving the probe travelled through
    // the real OMP stderr redaction path rather than any other event that
    // happens to quote the unique tag.
    let tagged =
        trace_capture::wait_for_event(Duration::from_secs(5), RATE_LIMITED_STDERR_PROBE_TAG);
    assert_eq!(
        tagged.message.as_deref(),
        Some("OMP child stderr"),
        "tagged stderr probe must be emitted by the OMP child stderr event: {}",
        tagged.text
    );
    assert!(
        tagged.text.contains("[redacted]"),
        "expected redaction marker on the tagged stderr line: {}",
        tagged.text
    );
    for sentinel in [DEEPSEEK_KEY, BEARER_SENTINEL, API_KEY_SENTINEL] {
        assert!(
            !tagged.text.contains(sentinel),
            "secret `{sentinel}` leaked into the tagged stderr trace line"
        );
    }
    // Global sweep: nothing captured anywhere in this binary may carry a
    // sentinel value, whatever the emitting event.
    let full_capture = trace_capture::snapshot();
    for sentinel in [DEEPSEEK_KEY, BEARER_SENTINEL, API_KEY_SENTINEL] {
        assert!(
            !full_capture.contains(sentinel),
            "secret `{sentinel}` leaked into captured trace logs"
        );
    }

    // Answering the recovery Card resolved the cut-off inside the answer
    // commit itself: the durable row is resolved and the Session projects
    // unpaused once the retry completes.
    let resolved_cutoff = env
        .store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff lookup")
        .expect("cutoff row");
    assert_eq!(resolved_cutoff.status, TurnCutoffStatus::Resolved);
    assert!(resolved_cutoff.resolved_at.is_some());
    let snapshot = get_json(port, "/api/snapshot");
    let session_entry = snapshot["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .find(|session| session["id"] == SESSION_ID)
        .cloned()
        .expect("e2e session still listed");
    assert_eq!(session_entry["paused"], json!(false));
    assert_eq!(session_entry["openCutoff"], Value::Null);
    let card_snapshot = snapshot["cards"]
        .as_array()
        .expect("cards array")
        .iter()
        .find(|card| card["id"] == card_id)
        .cloned()
        .expect("card in snapshot");
    assert_eq!(card_snapshot["status"], json!("answered"));

    // Durable events run key saves -> card created -> cutoff opened ->
    // answered -> resolved -> usage, and the HTTP events endpoint agrees.
    let expected_sequence = vec![
        EVENT_PROVIDER_STATUS_CHANGED.to_string(),
        EVENT_PROVIDER_STATUS_CHANGED.to_string(),
        EVENT_CARD_CREATED.to_string(),
        EVENT_TURN_CUTOFF_OPENED.to_string(),
        EVENT_CARD_ANSWERED.to_string(),
        EVENT_TURN_CUTOFF_RESOLVED.to_string(),
        EVENT_USAGE_RECORDED.to_string(),
    ];
    assert_eq!(event_types(&env.store), expected_sequence);
    let events_response = http_request(port, "GET", "/api/events", Some(TOKEN), None);
    assert_eq!(
        events_response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&events_response.body)
    );
    let events_http: Value = serde_json::from_slice(&events_response.body).expect("events JSON");
    let http_types: Vec<&str> = events_http["events"]
        .as_array()
        .expect("events array")
        .iter()
        .filter_map(|event| event["type"].as_str())
        .collect();
    assert_eq!(http_types.len(), expected_sequence.len());
    for (http_type, expected) in http_types.iter().zip(&expected_sequence) {
        assert_eq!(*http_type, expected.as_str());
    }

    // The usage ledger row read back through the store seam keeps measured
    // zeros as zeros and absent facts as NULL.
    let row = env
        .store
        .usage_record_by_message(SESSION_ID, ASSISTANT_MESSAGE_ID)
        .expect("usage lookup")
        .expect("usage row");
    assert_eq!(row.role, ModelRole::Mind);
    assert_eq!(row.provider, Provider::Deepseek);
    assert_eq!(row.model_id, "deepseek-v4-flash");
    assert_eq!(row.session_id.as_deref(), Some(SESSION_ID));
    assert_eq!(row.message_id.as_deref(), Some(ASSISTANT_MESSAGE_ID));
    assert_eq!(row.purpose, None);
    assert_eq!(row.project_id, None);
    assert_eq!(row.task_id, None);
    assert_eq!(row.drone_id, None);
    assert_eq!(row.input_tokens, 120);
    assert_eq!(row.output_tokens, 30);
    assert_eq!(row.cache_read_tokens, 0);
    assert_eq!(row.cache_write_tokens, 0);
    assert_eq!(row.total_tokens, 150);
    assert_eq!(row.reasoning_tokens, None);
    assert_eq!(row.context_tokens, None);
    assert_eq!(row.cost_input_usd, None);
    assert_eq!(row.cost_output_usd, None);
    assert_eq!(row.cost_cache_read_usd, None);
    assert_eq!(row.cost_cache_write_usd, None);
    assert_eq!(row.cost_total_usd, None);
    assert_eq!(row.created_at_ms, INJECTED_NOW_MS);

    // The durable usage_recorded event mirrors the row attribution.
    let usage_event = env
        .store
        .events(&EventsQuery {
            limit: 100,
            ..EventsQuery::default()
        })
        .expect("events")
        .into_iter()
        .find(|event| event.event_type == EVENT_USAGE_RECORDED)
        .expect("usage_recorded event");
    assert_eq!(
        usage_event.payload.fields.get("usageId"),
        Some(&json!(row.id))
    );
    assert_eq!(
        usage_event.payload.fields.get("role"),
        Some(&json!(ModelRole::Mind.as_str()))
    );
    assert_eq!(
        usage_event.payload.fields.get("provider"),
        Some(&json!(Provider::Deepseek.as_str()))
    );
    assert_eq!(
        usage_event.payload.fields.get("modelId"),
        Some(&json!("deepseek-v4-flash"))
    );
    assert_eq!(
        usage_event.payload.fields.get("inputTokens"),
        Some(&json!(120))
    );
    assert_eq!(
        usage_event.payload.fields.get("outputTokens"),
        Some(&json!(30))
    );
    assert_eq!(
        usage_event.payload.fields.get("totalTokens"),
        Some(&json!(150))
    );
    assert!(!usage_event.payload.fields.contains_key("purpose"));
    assert!(!usage_event.payload.fields.contains_key("reasoningTokens"));

    // Secret sweep: every home file except the test-authored stand-in script,
    // every captured CLI surface, the snapshot, events, and the log files.
    for (path, bytes) in read_home_bytes(&env.home) {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if name == "standin-scenario.json" {
            // Test-authored script input, not a product-produced surface.
            continue;
        }
        assert_absent(
            &bytes,
            DEEPSEEK_KEY,
            &format!("home file {}", path.display()),
        );
        assert_absent(&bytes, ZAI_KEY, &format!("home file {}", path.display()));
        assert_absent(
            &bytes,
            "local_jev",
            &format!("home file {}", path.display()),
        );
    }
    for surface in &surfaces {
        assert_absent(surface.as_bytes(), DEEPSEEK_KEY, "CLI surface");
        assert_absent(surface.as_bytes(), ZAI_KEY, "CLI surface");
        assert_absent(surface.as_bytes(), TOKEN, "CLI surface");
    }
    // Raw wire-byte sweeps of the served snapshot and events responses.
    let snapshot_response = http_request(port, "GET", "/api/snapshot", Some(TOKEN), None);
    assert_eq!(
        snapshot_response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&snapshot_response.body)
    );
    assert_absent(
        &snapshot_response.raw,
        DEEPSEEK_KEY,
        "snapshot raw response",
    );
    assert_absent(&snapshot_response.raw, ZAI_KEY, "snapshot raw response");
    assert_absent(&events_response.raw, DEEPSEEK_KEY, "events raw response");
    assert_absent(&events_response.raw, ZAI_KEY, "events raw response");
    common::assert_log_files_sanitized(
        &env.home.join("logs"),
        &[
            DEEPSEEK_KEY,
            ZAI_KEY,
            BEARER_SENTINEL,
            API_KEY_SENTINEL,
            TOKEN,
        ],
        &["authorization", "x-api-key"],
        "rate-limited recovery logs",
    );

    worker.dispose();
    env.hub.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_transient_retry_fires_once_after_injected_delay_and_resolves() {
    let mut env = TestEnv::new().await;
    // Only the active provider key is needed for this flow.
    let output = env.run_cli_with_stdin(
        ["provider", "key", "save", "deepseek"].as_slice(),
        &format!("{DEEPSEEK_KEY}\n"),
    );
    assert_cli_ok(&output, "deepseek: configured=yes verification=verified\n");

    let usage_service = UsageIngestionService::new(env.store.clone(), env.publisher.clone())
        .with_clock(Arc::new(FixedSessionClock(INJECTED_NOW_MS)));
    let recorder = Box::new(HubUsageRecorder::new(
        usage_service,
        UsageAttribution::new(ModelRole::Mind, Provider::Deepseek, "deepseek-v4-flash"),
    ));
    let mut worker = env.spawn_session_worker(recorder);
    expect_done(
        worker.request(
            WorkerRequest::WriteScenario {
                scenario: transient_scenario(TRANSIENT_STDERR_PROBE_TAG),
            },
            "write scenario",
        ),
        "write scenario",
    );
    expect_done(
        worker.request(
            WorkerRequest::Prompt {
                text: PROMPT_TEXT.to_string(),
            },
            "first prompt",
        ),
        "first prompt",
    );
    assert_eq!(worker.next_event(), busy_event());
    assert_eq!(worker.next_event(), expected_user_message());
    let observed_failure = worker.next_event();
    assert_eq!(observed_failure, expected_transient_failure());
    // Terminal `idle` ends the settled first turn exactly as documented in
    // `open_rate_limited_world`; no quiescence window is needed.
    assert_eq!(worker.next_event(), idle_event());

    let service = env.cutoff_service();
    let outcome = service
        .record_failed_turn(failed_cutoff_input(
            &observed_failure,
            ModelRole::Mind,
            Provider::Deepseek,
            available_key_state(),
        ))
        .await
        .expect("record failed turn")
        .expect("transient cut-off opens");
    let cutoff_id = outcome.cutoff.id.clone();
    assert_eq!(outcome.cutoff.kind, CutoffKind::NetworkTransient);
    // A transient failure never authors a Card; only the pause and the
    // scheduled single retry exist.
    assert_eq!(outcome.cutoff.card_id, None);
    assert!(env.store.snapshot().expect("snapshot").cards.is_empty());
    assert_eq!(
        event_types(&env.store),
        vec![
            EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string(),
        ]
    );

    // The retry is registered against the injected clock and does not run
    // before the ADR 0005 delay elapses.
    env.clock.wait_for_waiter().await;
    assert_eq!(env.clock.waiter_count(), 1);
    assert!(env.retry_control.calls().is_empty());
    assert!(
        env.store
            .session_is_paused(SESSION_ID)
            .expect("paused probe")
    );
    let snapshot = get_json(env.hub.port, "/api/snapshot");
    let session_entry = snapshot["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .find(|session| session["id"] == SESSION_ID)
        .cloned()
        .expect("e2e session listed");
    assert_eq!(session_entry["paused"], json!(true));
    assert_eq!(session_entry["openCutoff"]["id"], json!(cutoff_id));
    assert_eq!(
        session_entry["openCutoff"]["kind"],
        json!("network_transient")
    );

    // Advancing exactly the injected delay fires exactly one automatic retry
    // through the Session worker while the cut-off stays open.
    let retry_at_ms = INJECTED_NOW_MS + NETWORK_TRANSIENT_RETRY_DELAY_MS;
    env.clock.advance_to(retry_at_ms);
    env.retry_control.wait_for_calls(1).await;
    assert_eq!(
        env.retry_control.calls(),
        vec![format!("retry:{SESSION_ID}")]
    );
    assert_eq!(
        env.store
            .get_open_turn_cutoff(SESSION_ID)
            .expect("open lookup")
            .expect("cutoff stays open until success")
            .id,
        cutoff_id
    );
    assert!(
        env.store
            .session_is_paused(SESSION_ID)
            .expect("still paused")
    );

    // The retried turn recovers without duplicating the user turn.
    assert_eq!(worker.next_event(), busy_event());
    assert_eq!(worker.next_event(), expected_assistant_recovery());
    assert_eq!(worker.next_event(), idle_event());
    let (_home, transcript_path, _observation) = worker.paths();
    assert_eq!(
        transcript_events(&transcript_path),
        vec![
            expected_user_message(),
            expected_transient_failure(),
            expected_assistant_recovery(),
        ],
        "the automatic retry must not duplicate the persisted user message"
    );

    // Success resolves the cut-off at the injected instant and unpauses.
    // The success fact is the recovered turn observed above (busy, assistant
    // recovery, terminal idle); `record_retry_succeeded` is the documented
    // public cut-off seam that the production runtime drives when the Session
    // reports a cleanly completed retried turn. This harness calls that seam
    // directly after the observation, so resolution follows observed success
    // rather than clock advancement.
    let resolved = service
        .record_retry_succeeded(SESSION_ID)
        .await
        .expect("record retry success")
        .expect("resolved cutoff");
    assert_eq!(resolved.cutoff.id, cutoff_id);
    assert_eq!(resolved.cutoff.status, TurnCutoffStatus::Resolved);
    assert_eq!(
        resolved.cutoff.resolved_at.as_deref(),
        Some("2023-11-14T22:13:22.000Z")
    );
    assert!(
        !env.store
            .session_is_paused(SESSION_ID)
            .expect("unpaused probe")
    );
    assert_eq!(env.clock.waiter_count(), 0);

    // No second retry ever fires and no further events commit.
    env.clock.advance_to(retry_at_ms + 60_000);
    assert_eq!(env.retry_control.calls().len(), 1);
    assert_eq!(
        event_types(&env.store),
        vec![
            EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            // The recovered turn's usage fact commits before resolution.
            EVENT_USAGE_RECORDED.to_string(),
            EVENT_TURN_CUTOFF_RESOLVED.to_string(),
        ]
    );
    // A repeat success record is a no-op.
    assert!(
        service
            .record_retry_succeeded(SESSION_ID)
            .await
            .expect("repeat success")
            .is_none()
    );

    worker.dispose();
    env.hub.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_card_answer_commits_once_and_fixed_command_id_replays_cleanly() {
    let mut env = TestEnv::new().await;
    let output = env.run_cli_with_stdin(
        ["provider", "key", "save", "deepseek"].as_slice(),
        &format!("{DEEPSEEK_KEY}\n"),
    );
    assert_cli_ok(&output, "deepseek: configured=yes verification=verified\n");

    let FailureWorld {
        mut worker,
        cutoff_id,
        card_id,
    } = open_rate_limited_world(&mut env, HTTP_CARD_ANSWER_STDERR_PROBE_TAG).await;

    // Answer over raw loopback HTTP with one fixed command id.
    const COMMAND_ID: &str = "tes88-http-answer-fixed-id";
    let answer = HubCommand::AnswerCard(AnswerCard {
        card_id: card_id.clone(),
        action_id: "action_retry".to_string(),
        answers: None,
    });
    let response = post_command(env.hub.port, COMMAND_ID, &answer);
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    let first_result: Value = serde_json::from_slice(&response.body).expect("first response JSON");
    assert_eq!(first_result["commandId"], json!(COMMAND_ID));
    assert_eq!(first_result["result"]["type"], json!("card_answered"));
    assert_eq!(first_result["result"]["content"]["cardId"], json!(card_id));
    let resolution_id = first_result["result"]["content"]["resolutionId"]
        .as_str()
        .expect("resolution id")
        .to_string();
    assert!(!resolution_id.is_empty());

    // Raw wire-byte sweep of the committed answer response.
    assert_absent(&response.raw, DEEPSEEK_KEY, "card answer raw response");
    assert_absent(&response.raw, TOKEN, "card answer raw response");

    // The committed RetryTurn plan ran exactly once through the bridge.
    assert_eq!(
        env.effect_bridge.executor_plans(),
        vec![CardEffectExecutionPlan::RetryTurn {
            session_id: SESSION_ID.to_string(),
        }]
    );
    assert_eq!(
        env.effect_bridge.handler_calls(),
        vec![RecordedHandlerCall {
            effect: "retry_turn",
            cutoff_id: Some(cutoff_id.clone()),
            session_id: Some(SESSION_ID.to_string()),
        }]
    );

    // Drain the recovered turn so its usage fact commits deterministically.
    assert_eq!(worker.next_event(), busy_event());
    assert_eq!(worker.next_event(), expected_assistant_recovery());
    assert_eq!(worker.next_event(), idle_event());
    let sequence_after_first_answer = event_types(&env.store);
    assert_eq!(
        sequence_after_first_answer,
        vec![
            EVENT_PROVIDER_STATUS_CHANGED.to_string(),
            EVENT_CARD_CREATED.to_string(),
            EVENT_TURN_CUTOFF_OPENED.to_string(),
            EVENT_CARD_ANSWERED.to_string(),
            EVENT_TURN_CUTOFF_RESOLVED.to_string(),
            EVENT_USAGE_RECORDED.to_string(),
        ]
    );

    // Replaying the identical command id returns the stored receipt verbatim
    // without re-running the gate, the executor, or any durable event.
    let replay = post_command(env.hub.port, COMMAND_ID, &answer);
    assert_eq!(replay.status, 200);
    let replay_value: Value = serde_json::from_slice(&replay.body).expect("replay JSON");
    assert_eq!(replay_value, first_result, "replay receipt must match");
    // Raw wire-byte sweep of the replayed receipt.
    assert_absent(&replay.raw, DEEPSEEK_KEY, "replayed receipt raw response");
    assert_absent(&replay.raw, TOKEN, "replayed receipt raw response");
    assert_eq!(
        env.effect_bridge.executor_plans().len(),
        1,
        "replay must not re-execute the retry plan"
    );
    assert_eq!(
        env.effect_bridge.handler_calls().len(),
        1,
        "replay must not re-run the effect gate"
    );
    assert_eq!(event_types(&env.store), sequence_after_first_answer);
    let resolved_cutoff = env
        .store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff lookup")
        .expect("cutoff row");
    assert_eq!(resolved_cutoff.status, TurnCutoffStatus::Resolved);

    // First resolution wins: a different command id answering the answered
    // card conflicts and changes nothing.
    let conflicting = post_command(env.hub.port, "tes88-http-answer-second-id", &answer);
    assert_eq!(conflicting.status, 409);
    let conflict: Value = serde_json::from_slice(&conflicting.body).expect("conflict JSON");
    common::assert_error_object(&conflict, "conflict", "second answer");
    // Raw wire-byte sweep of the conflict error response.
    assert_absent(&conflicting.raw, DEEPSEEK_KEY, "conflict raw response");
    assert_absent(&conflicting.raw, TOKEN, "conflict raw response");
    assert_eq!(env.effect_bridge.executor_plans().len(), 1);
    assert_eq!(event_types(&env.store), sequence_after_first_answer);

    worker.dispose();
    env.hub.stop().await;
}

#[test]
fn reserved_v1_wire_values_anchor_this_suites_leak_sweeps() {
    // Core tests own the wrapper and default invariants: `Secret` Debug
    // renders exactly `Secret([redacted])` (tessik-core `secret.rs`), every
    // role default is pinned by tessik-core `model_roles.rs`, and `local_jev`
    // has no keychain account. This suite keeps only the two wire strings its
    // own leak sweeps forbid on live surfaces (the scenarios above scan for
    // these exact literals); if the contract renames them, these assertions
    // fail instead of the sweeps silently scanning for stale values.
    assert_eq!(Provider::LocalJev.as_str(), "local_jev");
    assert_eq!(ModelRole::SubMind.as_str(), "sub_mind");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v1_snapshot_settings_expose_only_chat_roles_and_chat_providers() {
    let env = TestEnv::new().await;
    let response = http_request(env.hub.port, "GET", "/api/snapshot", Some(TOKEN), None);
    assert_eq!(response.status, 200);
    let text = String::from_utf8(response.body).expect("snapshot UTF-8");

    // No V1-reserved value reaches the settings surface in any casing, across
    // the full raw response bytes: status line, headers, and body alike.
    for forbidden in ["local_jev", "sub_mind", "checkedAt", "apiKey"] {
        assert_absent(&response.raw, forbidden, "snapshot raw response");
    }

    let snapshot: Value = serde_json::from_str(&text).expect("snapshot JSON");
    // modelRoles carries exactly the three chat role slots.
    let model_roles = snapshot["settings"]["modelRoles"]
        .as_object()
        .expect("modelRoles object");
    let mut keys: Vec<&str> = model_roles.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["drone", "mind", "specialCircumstances"]);
    // providerStatus projects exactly the two chat providers, sanitized.
    assert_eq!(
        snapshot["settings"]["providerStatus"],
        json!([
            {"provider": "deepseek", "configured": false, "verification": "unverified"},
            {"provider": "zai", "configured": false, "verification": "unverified"},
        ])
    );

    env.hub.stop().await;
}
