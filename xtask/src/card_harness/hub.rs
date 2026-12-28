//! Ephemeral Hub sandbox, fixture seeding, and real-binary process lifecycle.
//!
//! The harness seeds Cards, evidence, Artifacts, and links through the real
//! durable store before starting the compiled `tessik-hub` binary against a
//! temporary `TESSIK_HOME`. The process is stopped with SIGTERM on Unix so
//! graceful shutdown, exit status, `hub.json` removal, and temp-home cleanup
//! are all verified rather than assumed.

use std::env;
use std::fmt;
use std::fs;
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;
use tessik_contract::{
    CardActionAuthoring, CardAuthoring, CardCheckAuthoring, CardEffect, CardEffectRetryTurn,
    CardEvidence, CardEvidenceAuthoring, CardPicture, CardPictureAuthoring, CardPictures,
    CardPicturesAuthoring, CheckStatus, CutoffKind, SessionKind,
};
use tessik_core::{
    Artifact, ArtifactLink, CardAuthorScope, CardIds, CardRevisionChange, OpenSessionRecord,
};
use tessik_hub::artifacts::ArtifactStore;
use tessik_store::{OpenTurnCutoffInput, Store};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
const DROP_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Hub name set over HTTP during the harness run.
pub const HUB_NAME: &str = "Harness Hub";

/// Deterministic Mind decision Card titles.
pub const MIND_R1_TITLE: &str = "Approve the harness plan";
pub const MIND_R2_TITLE: &str = "Approve the harness plan (revised)";
/// Deterministic Mind decision Card bodies (revision markers must never leave
/// the revision endpoint).
pub const MIND_R1_BODY: &str = "<p>Mind first revision HARNESS-MIND-R1-BODY</p>";
pub const MIND_R2_BODY: &str = "<p>Mind second revision HARNESS-MIND-R2-BODY</p>";
/// Action ids on the Mind decision Card. `legacy` exists only on revision 1 so
/// answering it after revision 2 exercises stale-action refusal.
pub const MIND_R1_ACTION: &str = "legacy";
pub const MIND_CHOICE_ACTION: &str = "ship";
pub const MIND_DECLINE_ACTION: &str = "hold";
/// Answer value collected with the decision answer.
pub const MIND_ANSWER_NAME: &str = "scope";
pub const MIND_ANSWER_VALUE: &str = "harness";

/// Host effect Card content and action.
pub const HOST_EFFECT_TITLE: &str = "Recover the cut-off turn";
pub const HOST_EFFECT_BODY: &str = "<p>Host effect card HARNESS-EFFECT-BODY</p>";
pub const HOST_EFFECT_ACTION: &str = "retry";

/// Host withdrawable Card content and action.
pub const HOST_WITHDRAW_TITLE: &str = "Withdrawable host card";
pub const HOST_WITHDRAW_BODY: &str = "<p>Host withdraw card HARNESS-WITHDRAW-BODY</p>";
pub const HOST_WITHDRAW_ACTION: &str = "approve";

/// Mind note Card used for thread replies, read state, note refusal, and
/// forbidden Mind withdrawal.
pub const MIND_THREAD_TITLE: &str = "Thread and read note";
pub const MIND_THREAD_BODY: &str = "<p>Mind thread note HARNESS-THREAD-BODY</p>";

/// Evidence narrative markers for the Host effect Card.
pub const EVIDENCE_WHAT_CHANGED: &str = "Harness evidence HARNESS-WHAT-CHANGED";
pub const EVIDENCE_VERIFIED: &str = "Harness evidence HARNESS-VERIFIED";
pub const EVIDENCE_RISK: &str = "Harness evidence HARNESS-RISK";
pub const EVIDENCE_NOT_DONE: &str = "Harness evidence HARNESS-NOT-DONE";
pub const EVIDENCE_CHECK_NAME: &str = "cargo test -p tessik-hub";
pub const EVIDENCE_CHECK_SUMMARY: &str = "harness fixture check passed";

/// Artifact payloads. The markers let checks prove artifact bytes never leak
/// into Card detail, revision, or event JSON.
pub const PICTURE_BYTES: &[u8] = b"\x89PNG\r\n\x1a\nTESSIK-HARNESS-PICTURE-BYTES";
pub const PICTURE_MEDIA_TYPE: &str = "image/png";
pub const PICTURE_FILENAME: &str = "before.png";
pub const LOG_BYTES: &[u8] = b"harness check log HARNESS-LOG-BYTES\n";
pub const LOG_MEDIA_TYPE: &str = "text/plain";
pub const LOG_FILENAME: &str = "harness-checks.log";

/// Failed harness setup, process management, or check plumbing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessError {
    message: String,
}

impl HarnessError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for HarnessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for HarnessError {}

impl From<std::io::Error> for HarnessError {
    fn from(error: std::io::Error) -> Self {
        Self::new(error.to_string())
    }
}

pub type Result<T, E = HarnessError> = std::result::Result<T, E>;

/// Deterministic UUIDv7-shaped entity identifier for fixtures.
pub fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

/// Cut-off identifier carried by the Host effect Card `retry_turn` payload.
pub fn host_effect_cutoff_id() -> String {
    entity(1102)
}

/// Owning Session identifier for the Host effect Card and its cut-off.
pub fn host_effect_session_id() -> String {
    entity(1103)
}

/// Seeded Artifact metadata and exact payload bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactFixture {
    pub id: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
    pub media_type: String,
    pub filename: String,
}

impl ArtifactFixture {
    fn from_artifact(artifact: Artifact, bytes: &[u8]) -> Self {
        Self {
            id: artifact.id,
            sha256: artifact.sha256,
            bytes: bytes.to_vec(),
            media_type: artifact.media_type,
            filename: artifact.original_filename,
        }
    }
}

/// Seeds and identifiers shared by all live and post-shutdown checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessFixtures {
    pub picture_artifact: ArtifactFixture,
    pub log_artifact: ArtifactFixture,
    pub mind_decision_card_id: String,
    pub mind_decision_revision1_id: String,
    pub mind_decision_revision2_id: String,
    pub host_effect_card_id: String,
    pub host_effect_revision_id: String,
    pub host_withdraw_card_id: String,
    pub host_withdraw_revision_id: String,
    pub mind_thread_card_id: String,
    pub mind_thread_revision_id: String,
}

/// Temporary Hub home sandbox with explicit cleanup verification.
pub struct Sandbox {
    dir: Option<TempDir>,
    root: PathBuf,
    home: PathBuf,
    fake_home: PathBuf,
}

impl Sandbox {
    pub fn new() -> Result<Self> {
        let dir = tempfile::tempdir().map_err(|error| {
            HarnessError::new(format!("creating harness tempdir failed: {error}"))
        })?;
        let root = dir.path().to_path_buf();
        let home = root.join("home");
        let fake_home = root.join("fake-home");
        Ok(Self {
            dir: Some(dir),
            root,
            home,
            fake_home,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn fake_home(&self) -> &Path {
        &self.fake_home
    }

    /// Build the isolated Hub process command for this sandbox.
    pub fn command(&self, binary: &Path) -> Command {
        let mut cmd = Command::new(binary);
        for var in [
            "TESSIK_HUB_NAME",
            "TESSIK_PORT",
            "TESSIK_DEV_ORIGIN",
            "TESSIK_TEST_ARTIFACT_GC_PERIOD_MS",
            "TESSIK_TEST_WS_PING_INTERVAL_MS",
            "TESSIK_TEST_HOST_EFFECTS_SUCCEED",
            "XDG_DATA_HOME",
            "LOCALAPPDATA",
        ] {
            cmd.env_remove(var);
        }
        cmd.env_remove("TESSIK_HOME");
        cmd.env("TESSIK_HOME", &self.home);
        cmd.env("HOME", &self.fake_home);
        cmd.env("TESSIK_TEST_HOST_EFFECTS_SUCCEED", "1");
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd
    }

    /// Open the durable store for fixture seeding.
    pub fn open_store(&self) -> Result<Store> {
        fs::create_dir_all(&self.home).map_err(|error| {
            HarnessError::new(format!(
                "creating temp home {}: {error}",
                self.home.display()
            ))
        })?;
        Store::open(&self.home.join("hub.db"))
            .map_err(|error| HarnessError::new(format!("opening seed store: {error}")))
    }

    /// Remove the temp root and verify it no longer exists.
    pub fn cleanup(&mut self) -> Result<()> {
        if let Some(dir) = self.dir.take() {
            let root = dir.path().to_path_buf();
            dir.close().map_err(|error| {
                HarnessError::new(format!(
                    "removing harness tempdir {}: {error}",
                    root.display()
                ))
            })?;
        }
        if self.root.exists() {
            return Err(HarnessError::new(format!(
                "harness tempdir still exists after cleanup: {}",
                self.root.display()
            )));
        }
        Ok(())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        self.dir.take();
    }
}

/// Parsed `hub.json` connection facts.
#[derive(Clone, PartialEq, Eq)]
pub struct HubInfo {
    pub token: String,
    pub port: u16,
}

impl fmt::Debug for HubInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubInfo")
            .field("token", &"[redacted]")
            .field("port", &self.port)
            .finish()
    }
}

impl HubInfo {
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn host_header(&self) -> (String, String) {
        ("Host".to_string(), format!("127.0.0.1:{}", self.port))
    }

    pub fn bearer_header(&self) -> (String, String) {
        (
            "Authorization".to_string(),
            format!("Bearer {}", self.token),
        )
    }
}

/// Observed shutdown outcome for the Hub process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubShutdown {
    pub exited: bool,
    pub exit_code: Option<i32>,
    pub forced: bool,
    pub hub_json_removed: bool,
    pub stdout: String,
    pub stderr: String,
}

impl HubShutdown {
    pub fn clean_exit(&self) -> bool {
        self.exited && !self.forced && self.exit_code == Some(0)
    }
}

/// Running Hub process guard. Dropping it always stops and reaps the child.
pub struct HubProcess {
    child: Option<Child>,
    info: HubInfo,
    home: PathBuf,
    shutdown: Option<HubShutdown>,
}

impl HubProcess {
    pub fn info(&self) -> &HubInfo {
        &self.info
    }

    /// Path to `<TESSIK_HOME>/hub.json`.
    pub fn hub_json_path(&self) -> PathBuf {
        self.home.join("hub.json")
    }

    /// Gracefully stop the Hub (SIGTERM on Unix), wait, collect output, and
    /// report whether `hub.json` was removed. Repeated calls return the first
    /// observed result.
    pub fn shutdown(&mut self) -> Result<HubShutdown> {
        if let Some(observed) = &self.shutdown {
            return Ok(observed.clone());
        }
        let Some(child) = self.child.as_mut() else {
            return Err(HarnessError::new("hub process is not present"));
        };

        #[cfg(unix)]
        let forced = {
            use nix::sys::signal::{Signal, kill};
            use nix::unistd::Pid;
            let raw = i32::try_from(child.id())
                .map_err(|_| HarnessError::new("hub process id does not fit in i32"))?;
            kill(Pid::from_raw(raw), Signal::SIGTERM).map_err(|error| {
                HarnessError::new(format!("sending SIGTERM to hub process: {error}"))
            })?;
            false
        };
        #[cfg(not(unix))]
        let forced = {
            child
                .kill()
                .map_err(|error| HarnessError::new(format!("stopping hub process: {error}")))?;
            true
        };

        let status = match wait_child(child, SHUTDOWN_TIMEOUT) {
            Ok(status) => status,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let stdout = read_pipe(child.stdout.take());
                let stderr = read_pipe(child.stderr.take());
                self.child = None;
                return Err(HarnessError::new(format!(
                    "{error}; stdout: {}; stderr: {}",
                    String::from_utf8_lossy(&stdout),
                    String::from_utf8_lossy(&stderr)
                )));
            }
        };
        let stdout = read_pipe(child.stdout.take());
        let stderr = read_pipe(child.stderr.take());
        let hub_json_path = self.hub_json_path();
        let hub_json_removed = {
            let removed = wait_hub_json_removed(&hub_json_path);
            #[cfg(unix)]
            {
                removed
            }
            #[cfg(not(unix))]
            {
                if removed {
                    true
                } else {
                    // The forced-kill fallback cannot run the Hub's own
                    // shutdown cleanup, so the harness removes its temporary
                    // readiness marker.
                    let _ = fs::remove_file(&hub_json_path);
                    !hub_json_path.exists()
                }
            }
        };
        self.child = None;

        let observed = HubShutdown {
            exited: true,
            exit_code: status.code(),
            forced,
            hub_json_removed,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        };
        self.shutdown = Some(observed.clone());
        Ok(observed)
    }
}

impl Drop for HubProcess {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        #[cfg(unix)]
        {
            use nix::sys::signal::{Signal, kill};
            use nix::unistd::Pid;
            if let Ok(raw) = i32::try_from(child.id()) {
                let _ = kill(Pid::from_raw(raw), Signal::SIGTERM);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = child.kill();
        }
        if wait_child(&mut child, DROP_SHUTDOWN_TIMEOUT).is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Find the compiled `tessik-hub` binary, building it with Cargo when absent.
pub fn find_hub_binary(repo_root: &Path) -> Result<PathBuf> {
    if let Some(found) = candidate_hub_binary(repo_root) {
        return Ok(found);
    }
    let output = Command::new("cargo")
        .arg("build")
        .arg("-p")
        .arg("tessik-hub")
        .arg("--locked")
        .current_dir(repo_root)
        .output()
        .map_err(|error| {
            HarnessError::new(format!(
                "running `cargo build -p tessik-hub --locked`: {error}"
            ))
        })?;
    if !output.status.success() {
        return Err(HarnessError::new(format!(
            "building tessik-hub failed with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    candidate_hub_binary(repo_root).ok_or_else(|| {
        HarnessError::new(format!(
            "tessik-hub binary not found after build under {} or next to current executable",
            repo_root.join("target").display()
        ))
    })
}

fn candidate_hub_binary(repo_root: &Path) -> Option<PathBuf> {
    let binary_name = format!("tessik-hub{}", env::consts::EXE_SUFFIX);
    let mut directories = Vec::new();
    if let Ok(current_exe) = env::current_exe()
        && let Some(parent) = current_exe.parent()
    {
        directories.push(parent.to_path_buf());
        if parent.file_name().and_then(|name| name.to_str()) == Some("deps")
            && let Some(profile_dir) = parent.parent()
        {
            directories.push(profile_dir.to_path_buf());
        }
    }
    directories.push(repo_root.join("target").join("debug"));
    directories.push(repo_root.join("target").join("release"));
    directories.into_iter().find_map(|dir| {
        let candidate = dir.join(&binary_name);
        candidate.is_file().then_some(candidate)
    })
}

/// Spawn the real Hub binary against `sandbox` and wait for readiness.
pub fn spawn_hub(binary: &Path, sandbox: &Sandbox) -> Result<HubProcess> {
    let mut cmd = sandbox.command(binary);
    let mut child = cmd.spawn().map_err(|error| {
        HarnessError::new(format!("spawning hub binary {}: {error}", binary.display()))
    })?;

    let info = match wait_for_hub_info(&mut child, sandbox.home()) {
        Ok(info) => info,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    if let Err(error) = wait_until_serving(&mut child, &info) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }

    Ok(HubProcess {
        child: Some(child),
        info,
        home: sandbox.home().to_path_buf(),
        shutdown: None,
    })
}

fn parse_hub_info(bytes: &[u8]) -> Result<HubInfo> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|error| HarnessError::new(format!("invalid hub.json JSON: {error}")))?;
    let object = value
        .as_object()
        .ok_or_else(|| HarnessError::new("hub.json is not a JSON object"))?;
    if object.len() != 2 || !object.contains_key("baseUrl") || !object.contains_key("token") {
        return Err(HarnessError::new(format!(
            "hub.json must have exactly baseUrl and token, got {:?}",
            object.keys().collect::<Vec<_>>()
        )));
    }
    let base_url = object
        .get("baseUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| HarnessError::new("hub.json baseUrl is not a string"))?;
    let token = object
        .get("token")
        .and_then(Value::as_str)
        .ok_or_else(|| HarnessError::new("hub.json token is not a string"))?
        .to_string();
    if token.is_empty() {
        return Err(HarnessError::new("hub.json token is empty"));
    }
    let port_text = base_url.strip_prefix("http://127.0.0.1:").ok_or_else(|| {
        HarnessError::new(format!(
            "hub.json baseUrl must be http://127.0.0.1:<port>, got {base_url}"
        ))
    })?;
    let port: u16 = port_text
        .parse()
        .map_err(|_| HarnessError::new(format!("hub.json baseUrl has invalid port: {base_url}")))?;
    if port == 0 {
        return Err(HarnessError::new(
            "hub.json baseUrl must report the bound port, not 0",
        ));
    }
    Ok(HubInfo { token, port })
}

fn wait_for_hub_info(child: &mut Child, home: &Path) -> Result<HubInfo> {
    let path = home.join("hub.json");
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        let last_problem = match fs::read(&path) {
            Ok(bytes) => match parse_hub_info(&bytes) {
                Ok(info) => return Ok(info),
                Err(error) => error.to_string(),
            },
            Err(error) => format!("reading {}: {error}", path.display()),
        };
        if let Some(status) = child.try_wait().map_err(|error| {
            HarnessError::new(format!("polling hub process before readiness: {error}"))
        })? {
            let stderr = read_pipe(child.stderr.take());
            let stdout = read_pipe(child.stdout.take());
            return Err(HarnessError::new(format!(
                "hub exited before writing hub.json: {status}; stdout: {}; stderr: {}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            )));
        }
        if Instant::now() >= deadline {
            return Err(HarnessError::new(format!(
                "timed out waiting for hub.json ({last_problem})"
            )));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_until_serving(child: &mut Child, info: &HubInfo) -> Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], info.port));
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Ok(stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(200)) {
            drop(stream);
            return Ok(());
        }
        if let Some(status) = child.try_wait().map_err(|error| {
            HarnessError::new(format!(
                "polling hub process while waiting for listener: {error}"
            ))
        })? {
            let stderr = read_pipe(child.stderr.take());
            let stdout = read_pipe(child.stdout.take());
            return Err(HarnessError::new(format!(
                "hub exited before serving on port {}: {status}; stdout: {}; stderr: {}",
                info.port,
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            )));
        }
        if Instant::now() >= deadline {
            return Err(HarnessError::new(format!(
                "timed out waiting for hub listener on port {}",
                info.port
            )));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_child(child: &mut Child, timeout: Duration) -> Result<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    return Err(HarnessError::new(format!(
                        "timed out waiting for hub process after {timeout:?}"
                    )));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                return Err(HarnessError::new(format!(
                    "polling hub process during shutdown: {error}"
                )));
            }
        }
    }
}

fn wait_hub_json_removed(path: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if !path.exists() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn read_pipe<R: Read>(pipe: Option<R>) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut out);
    }
    out
}

/// Seed Artifacts, evidence links, and all fixture Cards into a fresh home.
pub fn seed_fixtures(sandbox: &Sandbox) -> Result<HarnessFixtures> {
    let store = sandbox.open_store()?;
    let artifacts = ArtifactStore::new(sandbox.home().to_path_buf(), store.clone());
    let result = seed_into(&store, &artifacts);
    let close = store
        .close_clean()
        .map_err(|error| HarnessError::new(format!("closing seed store: {error}")));
    let fixtures = result?;
    close?;
    Ok(fixtures)
}

fn seed_into(store: &Store, artifacts: &ArtifactStore) -> Result<HarnessFixtures> {
    let created_at_ms = 1_700_000_000_000i64;

    let picture = artifacts
        .put(
            PICTURE_BYTES,
            PICTURE_MEDIA_TYPE,
            PICTURE_FILENAME,
            created_at_ms,
        )
        .map_err(|error| HarnessError::new(format!("seeding picture artifact: {error}")))?;
    let log = artifacts
        .put(LOG_BYTES, LOG_MEDIA_TYPE, LOG_FILENAME, created_at_ms + 1)
        .map_err(|error| HarnessError::new(format!("seeding log artifact: {error}")))?;

    let mind_decision_card_id = entity(1000);
    let mind_decision_revision1_id = entity(1001);
    let mind_decision_revision2_id = entity(1002);
    let host_effect_card_id = entity(1100);
    let host_effect_revision_id = entity(1101);
    let host_effect_session_id = host_effect_session_id();
    let host_withdraw_card_id = entity(1200);
    let host_withdraw_revision_id = entity(1201);
    let mind_thread_card_id = entity(1300);
    let mind_thread_revision_id = entity(1301);

    store
        .open_session(OpenSessionRecord {
            id: host_effect_session_id.clone(),
            kind: SessionKind::Mind,
            drone_id: None,
            session_dir: "harness-host-effect-session".to_string(),
            native_session_file: "harness-host-effect-native.jsonl".to_string(),
            stamp: "a".repeat(64),
            prompt_hash: "b".repeat(64),
            tools_hash: "c".repeat(64),
            cwd: "/work".to_string(),
            created_at_ms,
        })
        .map_err(|error| HarnessError::new(format!("seeding host effect session: {error}")))?;

    // Host effect Card carries narrative evidence, pictures, and a check log.
    // The retry_turn effect requires an open cut-off row linked to the Card and
    // its owning Session; answering resolves it atomically.
    store
        .open_turn_cutoff_with_card(
            &host_effect_cutoff_id(),
            OpenTurnCutoffInput {
                session_id: host_effect_session_id.clone(),
                project_id: None,
                task_id: None,
                drone_id: None,
                kind: CutoffKind::RateLimited,
                stop_reason: "error".to_string(),
                error_status: Some(429),
                error_id: None,
                retryable: Some(true),
                failed_message_id: None,
                card_id: Some(host_effect_card_id.clone()),
                created_at_ms: created_at_ms + 10,
            },
            &CardAuthorScope::Host,
            &CardAuthoring {
                project_id: None,
                task_id: None,
                drone_id: None,
                session_id: Some(host_effect_session_id),
                title: HOST_EFFECT_TITLE.to_string(),
                body: HOST_EFFECT_BODY.to_string(),
                actions: vec![action(
                    HOST_EFFECT_ACTION,
                    "Retry turn",
                    true,
                    Some(CardEffect::RetryTurn(CardEffectRetryTurn {
                        cutoff_id: host_effect_cutoff_id(),
                    })),
                )],
                evidence: Some(host_evidence_authoring(&picture.id, &log.id)),
            },
            CardIds {
                card_id: host_effect_card_id.clone(),
                revision_id: host_effect_revision_id.clone(),
            },
        )
        .map_err(|error| HarnessError::new(format!("seeding host effect cutoff: {error}")))?;

    // Mind decision Card with an old revision action and a revised action set.
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &CardAuthoring {
                project_id: None,
                task_id: None,
                drone_id: None,
                session_id: None,
                title: MIND_R1_TITLE.to_string(),
                body: MIND_R1_BODY.to_string(),
                actions: vec![action(MIND_R1_ACTION, "Legacy choice", true, None)],
                evidence: Some(mind_evidence_authoring(&picture.id)),
            },
            CardIds {
                card_id: mind_decision_card_id.clone(),
                revision_id: mind_decision_revision1_id.clone(),
            },
            created_at_ms + 20,
        )
        .map_err(|error| HarnessError::new(format!("seeding mind decision card: {error}")))?;
    store
        .revise_card(
            &CardAuthorScope::Mind,
            &mind_decision_card_id,
            &mind_decision_revision2_id,
            &CardRevisionChange {
                title: Some(MIND_R2_TITLE.to_string()),
                body: Some(MIND_R2_BODY.to_string()),
                actions: Some(vec![
                    action(MIND_CHOICE_ACTION, "Ship the change", true, None),
                    action(MIND_DECLINE_ACTION, "Hold the change", false, None),
                ]),
                evidence: Some(mind_evidence_wire(&picture.id)),
            },
            created_at_ms + 30,
        )
        .map_err(|error| HarnessError::new(format!("revising mind decision card: {error}")))?;

    // Host withdrawable Card.
    store
        .emit_card(
            &CardAuthorScope::Host,
            &CardAuthoring {
                project_id: None,
                task_id: None,
                drone_id: None,
                session_id: None,
                title: HOST_WITHDRAW_TITLE.to_string(),
                body: HOST_WITHDRAW_BODY.to_string(),
                actions: vec![action(HOST_WITHDRAW_ACTION, "Approve", true, None)],
                evidence: None,
            },
            CardIds {
                card_id: host_withdraw_card_id.clone(),
                revision_id: host_withdraw_revision_id.clone(),
            },
            created_at_ms + 40,
        )
        .map_err(|error| HarnessError::new(format!("seeding host withdraw card: {error}")))?;

    // Mind note Card for threads, read state, note refusal, and Mind withdraw.
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &CardAuthoring {
                project_id: None,
                task_id: None,
                drone_id: None,
                session_id: None,
                title: MIND_THREAD_TITLE.to_string(),
                body: MIND_THREAD_BODY.to_string(),
                actions: Vec::new(),
                evidence: None,
            },
            CardIds {
                card_id: mind_thread_card_id.clone(),
                revision_id: mind_thread_revision_id.clone(),
            },
            created_at_ms + 50,
        )
        .map_err(|error| HarnessError::new(format!("seeding mind thread card: {error}")))?;

    // Link evidence artifacts so startup GC never collects them and owner
    // references exist for the seeded Cards.
    for link in [
        ArtifactLink {
            artifact_id: picture.id.clone(),
            owner_type: "card".to_string(),
            owner_id: host_effect_card_id.clone(),
            role: "evidence".to_string(),
        },
        ArtifactLink {
            artifact_id: log.id.clone(),
            owner_type: "card".to_string(),
            owner_id: host_effect_card_id.clone(),
            role: "check_log".to_string(),
        },
        ArtifactLink {
            artifact_id: picture.id.clone(),
            owner_type: "card".to_string(),
            owner_id: mind_decision_card_id.clone(),
            role: "evidence".to_string(),
        },
    ] {
        store
            .link_artifact(link)
            .map_err(|error| HarnessError::new(format!("linking fixture artifact: {error}")))?;
    }

    Ok(HarnessFixtures {
        picture_artifact: ArtifactFixture::from_artifact(picture, PICTURE_BYTES),
        log_artifact: ArtifactFixture::from_artifact(log, LOG_BYTES),
        mind_decision_card_id,
        mind_decision_revision1_id,
        mind_decision_revision2_id,
        host_effect_card_id,
        host_effect_revision_id,
        host_withdraw_card_id,
        host_withdraw_revision_id,
        mind_thread_card_id,
        mind_thread_revision_id,
    })
}

fn action(id: &str, label: &str, default: bool, effect: Option<CardEffect>) -> CardActionAuthoring {
    CardActionAuthoring {
        id: id.to_string(),
        label: label.to_string(),
        default: Some(default),
        danger: None,
        declines: None,
        effect,
    }
}

fn mind_pictures_authoring(picture_id: &str) -> CardPicturesAuthoring {
    CardPicturesAuthoring {
        before: vec![CardPictureAuthoring {
            artifact_id: picture_id.to_string(),
            caption: "Before".to_string(),
            alt: "Before harness state".to_string(),
            is_new: None,
        }],
        after: vec![CardPictureAuthoring {
            artifact_id: picture_id.to_string(),
            caption: "After".to_string(),
            alt: "After harness state".to_string(),
            is_new: Some(true),
        }],
    }
}

fn mind_evidence_authoring(picture_id: &str) -> CardEvidenceAuthoring {
    CardEvidenceAuthoring {
        what_changed: EVIDENCE_WHAT_CHANGED.to_string(),
        verified: EVIDENCE_VERIFIED.to_string(),
        risk: EVIDENCE_RISK.to_string(),
        not_done: EVIDENCE_NOT_DONE.to_string(),
        pictures: mind_pictures_authoring(picture_id),
        checks: Vec::new(),
    }
}

fn mind_evidence_wire(picture_id: &str) -> CardEvidence {
    CardEvidence {
        what_changed: EVIDENCE_WHAT_CHANGED.to_string(),
        verified: EVIDENCE_VERIFIED.to_string(),
        risk: EVIDENCE_RISK.to_string(),
        not_done: EVIDENCE_NOT_DONE.to_string(),
        pictures: CardPictures {
            before: vec![CardPicture {
                artifact_id: picture_id.to_string(),
                caption: "Before".to_string(),
                alt: "Before harness state".to_string(),
                is_new: None,
            }],
            after: vec![CardPicture {
                artifact_id: picture_id.to_string(),
                caption: "After".to_string(),
                alt: "After harness state".to_string(),
                is_new: Some(true),
            }],
        },
        checks: Vec::new(),
    }
}

fn host_evidence_authoring(picture_id: &str, log_artifact_id: &str) -> CardEvidenceAuthoring {
    CardEvidenceAuthoring {
        what_changed: EVIDENCE_WHAT_CHANGED.to_string(),
        verified: EVIDENCE_VERIFIED.to_string(),
        risk: EVIDENCE_RISK.to_string(),
        not_done: EVIDENCE_NOT_DONE.to_string(),
        pictures: CardPicturesAuthoring {
            before: vec![CardPictureAuthoring {
                artifact_id: picture_id.to_string(),
                caption: "Before".to_string(),
                alt: "Before cut-off state".to_string(),
                is_new: None,
            }],
            after: vec![CardPictureAuthoring {
                artifact_id: picture_id.to_string(),
                caption: "After".to_string(),
                alt: "After cut-off state".to_string(),
                is_new: Some(true),
            }],
        },
        checks: vec![CardCheckAuthoring {
            name: EVIDENCE_CHECK_NAME.to_string(),
            status: CheckStatus::Passed,
            summary: Some(EVIDENCE_CHECK_SUMMARY.to_string()),
            log_artifact_id: Some(log_artifact_id.to_string()),
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessik_contract::CheckStatus;

    #[test]
    fn parse_hub_info_requires_loopback_base_url_and_exact_keys() {
        let valid = br#"{"baseUrl":"http://127.0.0.1:4123","token":"abc"}"#;
        let info = parse_hub_info(valid).expect("valid hub info");
        assert_eq!(info.port, 4123);
        assert_eq!(info.token, "abc");
        assert_eq!(info.base_url(), "http://127.0.0.1:4123");
        assert_eq!(
            info.host_header(),
            ("Host".to_string(), "127.0.0.1:4123".to_string())
        );
        assert_eq!(
            info.bearer_header(),
            ("Authorization".to_string(), "Bearer abc".to_string())
        );

        for invalid in [
            br#"{"baseUrl":"http://127.0.0.1:0","token":"abc"}"#.as_slice(),
            br#"{"baseUrl":"http://localhost:4123","token":"abc"}"#,
            br#"{"baseUrl":"http://127.0.0.1:4123","token":""}"#,
            br#"{"baseUrl":"http://127.0.0.1:4123","token":"abc","extra":1}"#,
            br#"{"baseUrl":"http://127.0.0.1:4123"}"#,
            b"not json",
        ] {
            assert!(
                parse_hub_info(invalid).is_err(),
                "invalid hub.json accepted: {}",
                String::from_utf8_lossy(invalid)
            );
        }
    }

    #[test]
    fn hub_info_debug_redacts_token() {
        let info =
            parse_hub_info(br#"{"baseUrl":"http://127.0.0.1:4123","token":"top-secret-token"}"#)
                .expect("valid hub info");
        let rendered = format!("{info:?}");
        assert!(rendered.contains("[redacted]"));
        assert!(!rendered.contains("top-secret-token"));
    }

    #[test]
    fn seeded_evidence_check_matches_fixture_shape() {
        let authoring = host_evidence_authoring(
            "018f0000-0000-7000-8000-000000001100",
            "018f0000-0000-7000-8000-000000001101",
        );
        assert_eq!(authoring.what_changed, EVIDENCE_WHAT_CHANGED);
        assert_eq!(authoring.pictures.before.len(), 1);
        assert_eq!(authoring.pictures.after[0].is_new, Some(true));
        assert_eq!(authoring.checks.len(), 1);
        assert_eq!(authoring.checks[0].name, EVIDENCE_CHECK_NAME);
        assert_eq!(authoring.checks[0].status, CheckStatus::Passed);
    }
}
