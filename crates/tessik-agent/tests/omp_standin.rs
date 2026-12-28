use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use tessik_agent::rpc::schema::canonical_schema_hash;

const TIMEOUT: Duration = Duration::from_secs(10);
const SENTINEL_KEY: &str = "tessik-standin-sentinel-deepseek-key-0123456789abcdef";
/// Known-good SHA-256 hex digest of `SENTINEL_KEY` bytes.
const SENTINEL_KEY_SHA256: &str =
    "066ea9e1b70daa208ce35ea34b1c73af0c2f0226683d455679e98e56f70b7fd4";

/// Runtime-injected internal variables that can appear in a child's raw
/// environment despite env_clear: the LLVM profile runtime adds
/// `__LLVM_PROFILE_RT_INIT_ONCE` under cargo llvm-cov, and macOS adds
/// `__CF_USER_TEXT_ENCODING`. Neither is launcher-controlled.
const RUNTIME_INJECTED_ENV_KEYS: &[&str] =
    &["__LLVM_PROFILE_RT_INIT_ONCE", "__CF_USER_TEXT_ENCODING"];

/// Returns the observed environment keys with runtime-injected internal
/// variables removed, so exact comparisons still catch any unexpected
/// launcher or ambient key.
fn observed_env_keys_without_runtime_injected(observation: &Value) -> Vec<String> {
    observation["envKeys"]
        .as_array()
        .expect("observation envKeys array")
        .iter()
        .map(|key| key.as_str().expect("envKey string").to_string())
        .filter(|key| !RUNTIME_INJECTED_ENV_KEYS.contains(&key.as_str()))
        .collect()
}

struct Standin {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    _dir: Option<tempfile::TempDir>,
}

impl Standin {
    fn spawn_default() -> Self {
        Self::spawn_with_args(&[])
    }

    fn spawn_scenario(scenario: &Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scenario.json");
        fs::write(&path, serde_json::to_vec(scenario).unwrap()).unwrap();
        let mut standin = Self::spawn_with_args(&[path.to_str().unwrap()]);
        standin._dir = Some(dir);
        standin
    }

    fn spawn_with_args(args: &[&str]) -> Self {
        Self::spawn_command(args, None)
    }

    fn spawn_with_env(scenario_env: &str) -> Self {
        Self::spawn_command(&[], Some(scenario_env))
    }

    fn spawn_command(args: &[&str], scenario_env: Option<&str>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"));
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match scenario_env {
            Some(value) => {
                command.env("TESSIK_OMP_STANDIN_SCENARIO", value);
            }
            None => {
                command.env_remove("TESSIK_OMP_STANDIN_SCENARIO");
            }
        }
        Self::from_command(command)
    }

    fn spawn_omp(home: &Path, cwd: &Path, args: &[String]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"));
        command
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .env("HOME", home)
            .env("DEEPSEEK_API_KEY", SENTINEL_KEY)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Self::from_command(command)
    }

    fn from_command(mut command: Command) -> Self {
        let mut child = command.spawn().expect("spawn stand-in");
        let stdin = child.stdin.take().expect("stdin pipe");
        let stdout = child.stdout.take().expect("stdout pipe");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        while line.ends_with('\n') || line.ends_with('\r') {
                            line.pop();
                        }
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            lines,
            _dir: None,
        }
    }

    fn send_line(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    fn send_json(&mut self, value: &Value) {
        self.send_line(&serde_json::to_string(value).unwrap());
    }

    fn recv_line(&self) -> String {
        self.lines
            .recv_timeout(TIMEOUT)
            .unwrap_or_else(|error| panic!("timed out waiting for stdout line: {error}"))
    }

    fn recv_json(&self) -> Value {
        let line = self.recv_line();
        serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("stdout line is not JSON {line:?}: {error}"))
    }

    fn expect_no_line(&self, wait: Duration) {
        match self.lines.recv_timeout(wait) {
            Err(RecvTimeoutError::Timeout) => {}
            other => panic!("expected no stdout line, got {other:?}"),
        }
    }

    fn close_stdin(&mut self) {
        self.stdin.take();
    }

    fn wait_exit(&mut self) -> ExitStatus {
        self.child.wait().expect("wait for stand-in exit")
    }
}

impl Drop for Standin {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set mode");
    #[cfg(not(unix))]
    let _ = (path, mode);
}

struct OmpWorld {
    _dir: tempfile::TempDir,
    home: PathBuf,
    cwd: PathBuf,
    session_dir: PathBuf,
    system_prompt: PathBuf,
    config: PathBuf,
}

impl OmpWorld {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let home = root.join("home");
        fs::create_dir(&home).expect("create home");
        set_mode(&home, 0o700);
        let cwd = root.join("cwd");
        fs::create_dir(&cwd).expect("create cwd");
        let session_dir = root.join("session");
        fs::create_dir(&session_dir).expect("create session dir");
        set_mode(&session_dir, 0o700);
        let system_prompt = root.join("system-prompt.md");
        fs::write(&system_prompt, "system prompt").expect("write system prompt");
        set_mode(&system_prompt, 0o600);
        let config = root.join("overlay.toml");
        fs::write(&config, "overlay = true\n").expect("write config");
        set_mode(&config, 0o600);
        Self {
            _dir: dir,
            home,
            cwd,
            session_dir,
            system_prompt,
            config,
        }
    }

    fn scenario_path(&self) -> PathBuf {
        self.home.join("standin-scenario.json")
    }

    fn observation_path(&self) -> PathBuf {
        self.home.join("standin-observation.json")
    }

    fn write_scenario(&self, scenario: &Value) {
        fs::write(
            self.scenario_path(),
            serde_json::to_vec(scenario).expect("serialize scenario"),
        )
        .expect("write scenario");
    }

    fn args(&self) -> Vec<String> {
        vec![
            "--mode".to_string(),
            "rpc".to_string(),
            "--no-ui".to_string(),
            "--cwd".to_string(),
            self.cwd.to_string_lossy().into_owned(),
            "--session-dir".to_string(),
            self.session_dir.to_string_lossy().into_owned(),
            "--system-prompt".to_string(),
            self.system_prompt.to_string_lossy().into_owned(),
            "--model".to_string(),
            "deepseek/deepseek-chat".to_string(),
            "--thinking".to_string(),
            "high".to_string(),
            "--approval-mode".to_string(),
            "yolo".to_string(),
            "--no-extensions".to_string(),
            "--no-skills".to_string(),
            "--no-rules".to_string(),
            "--no-lsp".to_string(),
            "--no-pty".to_string(),
            "--config".to_string(),
            self.config.to_string_lossy().into_owned(),
            "--no-tools".to_string(),
        ]
    }

    fn spawn(&self) -> Standin {
        self.spawn_with_args(&self.args())
    }

    fn spawn_with_args(&self, args: &[String]) -> Standin {
        Standin::spawn_omp(&self.home, &self.cwd, args)
    }

    fn read_observation(&self) -> Value {
        self.try_read_observation()
            .expect("observation file present and valid JSON")
    }

    fn try_read_observation(&self) -> Option<Value> {
        let bytes = fs::read(self.observation_path()).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn observation_text(&self) -> String {
        fs::read_to_string(self.observation_path()).expect("read observation text")
    }

    fn wait_for_observation(&self, predicate: impl Fn(&Value) -> bool) -> Value {
        wait_for_observation_file(&self.observation_path(), predicate)
    }
}

fn wait_for_observation_file(path: &Path, predicate: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Ok(bytes) = fs::read(path)
            && let Ok(observation) = serde_json::from_slice::<Value>(&bytes)
            && predicate(&observation)
        {
            return observation;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for observation condition at {}",
            path.display()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn descendant_pids(observation: &Value) -> Vec<u32> {
    observation["descendantPids"]
        .as_array()
        .expect("descendantPids array")
        .iter()
        .map(|pid| u32::try_from(pid.as_u64().expect("pid number")).expect("pid fits u32"))
        .collect()
}

#[cfg(target_os = "linux")]
fn pid_alive(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.chars().next())
            .is_some_and(|state| state != 'Z' && state != 'X'),
        Err(_) => false,
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn pid_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()))
}

#[cfg(unix)]
fn force_kill(pid: u32) {
    let _ = Command::new("kill")
        .args(["-9", &pid.to_string()])
        .stderr(Stdio::null())
        .status();
}

#[cfg(windows)]
fn force_kill(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F", "/T"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

struct DescendantGuard {
    pids: Vec<u32>,
}

impl DescendantGuard {
    fn new(pids: Vec<u32>) -> Self {
        Self { pids }
    }

    fn force_kill_all(&self) {
        for pid in &self.pids {
            force_kill(*pid);
        }
    }

    fn wait_all_dead(&self) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if self.pids.iter().all(|pid| !pid_alive(*pid)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for descendants to die"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for DescendantGuard {
    fn drop(&mut self) {
        self.force_kill_all();
    }
}

#[test]
fn omp_launch_reads_home_scenario_and_observes_sanitized_env() {
    let world = OmpWorld::new();
    world.write_scenario(&json!({
        "getState": {"dumpTools": [{"name": "from_home_scenario"}]},
        "observePaths": [{"name": "overlay", "path": world.config.to_string_lossy()}],
    }));

    let mut standin = world.spawn();
    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({"type": "get_state", "id": 2}));
    let state = standin.recv_json();
    assert_eq!(state["type"], "get_state_result");
    assert_eq!(state["id"], 2);
    assert_eq!(state["success"], true);
    assert_eq!(state["dumpTools"], json!([{"name": "from_home_scenario"}]));

    standin.send_json(&json!({"type": "abort", "id": 10}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "abort_result", "id": 10, "success": true})
    );
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    let observation = world.read_observation();
    assert_eq!(
        observation["argv"],
        json!(world.args().iter().map(String::as_str).collect::<Vec<_>>())
    );
    let observed_cwd = PathBuf::from(observation["cwd"].as_str().expect("cwd string"));
    assert_eq!(
        fs::canonicalize(observed_cwd).expect("canonical observed cwd"),
        fs::canonicalize(&world.cwd).expect("canonical expected cwd")
    );
    assert_eq!(
        observed_env_keys_without_runtime_injected(&observation),
        vec!["DEEPSEEK_API_KEY", "HOME"]
    );
    assert_eq!(
        observation["envValues"],
        json!({"HOME": world.home.to_string_lossy()})
    );
    assert_eq!(
        observation["envKeyHashes"],
        json!({"DEEPSEEK_API_KEY": SENTINEL_KEY_SHA256})
    );
    assert_eq!(
        observation["flags"],
        json!({
            "mode": "rpc",
            "cwd": world.cwd.to_string_lossy(),
            "sessionDir": world.session_dir.to_string_lossy(),
            "systemPrompt": world.system_prompt.to_string_lossy(),
            "model": "deepseek/deepseek-chat",
            "thinking": "high",
            "approvalMode": "yolo",
            "config": world.config.to_string_lossy(),
            "tools": null,
            "resume": null,
            "noUi": true,
            "noExtensions": true,
            "noSkills": true,
            "noRules": true,
            "noLsp": true,
            "noPty": true,
            "noTools": true,
        })
    );
    assert_eq!(observation["repeatedArgs"], json!([]));
    assert_eq!(observation["unknownArgs"], json!([]));
    assert_eq!(observation["descendantPids"], json!([]));

    let observed_paths = observation["observedPaths"]
        .as_array()
        .expect("observedPaths");
    let find_path = |name: &str| {
        observed_paths
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap_or_else(|| panic!("missing observed path {name}"))
            .clone()
    };
    let home = find_path("home");
    assert_eq!(home["path"], world.home.to_string_lossy().as_ref());
    assert_eq!(home["exists"], true);
    assert_eq!(home["isDir"], true);
    assert_eq!(home["isFile"], false);
    let prompt = find_path("systemPrompt");
    assert_eq!(prompt["exists"], true);
    assert_eq!(prompt["isFile"], true);
    assert_eq!(prompt["isDir"], false);
    let session = find_path("sessionDir");
    assert_eq!(session["exists"], true);
    assert_eq!(session["isDir"], true);
    let overlay = find_path("overlay");
    assert_eq!(overlay["exists"], true);
    assert_eq!(overlay["isFile"], true);
    #[cfg(unix)]
    {
        assert_eq!(home["mode"], "0700");
        assert_eq!(prompt["mode"], "0600");
        assert_eq!(overlay["mode"], "0600");
        assert_eq!(session["mode"], "0700");
    }
    #[cfg(not(unix))]
    {
        assert!(home["mode"].is_null());
    }

    let lifecycle = &observation["lifecycle"];
    let started_seq = lifecycle["started"]["seq"].as_u64().expect("started seq");
    assert_eq!(started_seq, 1);
    let commands = lifecycle["controlCommands"]
        .as_array()
        .expect("controlCommands array");
    let get_state = commands
        .iter()
        .find(|entry| entry["type"] == "get_state")
        .expect("get_state command recorded");
    assert_eq!(get_state["id"], 2);
    let abort = commands
        .iter()
        .find(|entry| entry["type"] == "abort")
        .expect("abort command recorded");
    assert_eq!(abort["id"], 10);
    let abort_seq = abort["seq"].as_u64().expect("abort seq");
    let stdin_closed_seq = lifecycle["stdinClosed"]["seq"]
        .as_u64()
        .expect("stdinClosed seq");
    let exited_seq = lifecycle["exited"]["seq"].as_u64().expect("exited seq");
    assert!(started_seq < get_state["seq"].as_u64().unwrap());
    assert!(abort_seq < stdin_closed_seq);
    assert!(stdin_closed_seq < exited_seq);
    assert_eq!(lifecycle["exited"]["code"], 0);

    #[cfg(unix)]
    {
        let mode = fs::metadata(world.observation_path())
            .expect("observation metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    assert!(!world.observation_text().contains(SENTINEL_KEY));
}

#[test]
fn legacy_scenario_observation_path_records_abort_and_descendants() {
    let dir = tempfile::tempdir().expect("tempdir");
    let observation_path = dir.path().join("legacy-observation.json");
    let scenario_path = scenario_file(
        &dir,
        &json!({
            "observationPath": observation_path.to_string_lossy(),
            "spawnDescendant": true,
            "ignoreStdinClose": true,
        }),
    );
    let read_observation = || -> Option<Value> {
        let bytes = fs::read(&observation_path).ok()?;
        serde_json::from_slice(&bytes).ok()
    };

    let mut standin = Standin::spawn_with_args(&[&scenario_path]);
    assert_eq!(standin.recv_json()["type"], "ready");
    let observation = read_observation().expect("legacy observation written");
    let pids = descendant_pids(&observation);
    assert_eq!(pids.len(), 2);
    let guard = DescendantGuard::new(pids.clone());
    for pid in &pids {
        assert!(pid_alive(*pid), "descendant {pid} should be alive");
    }

    standin.send_json(&json!({"type": "abort", "id": 5}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "abort_result", "id": 5, "success": true})
    );
    let observation = read_observation().expect("observation after abort");
    let abort = observation["lifecycle"]["controlCommands"]
        .as_array()
        .expect("controlCommands array")
        .iter()
        .find(|entry| entry["type"] == "abort")
        .expect("abort recorded");
    assert_eq!(abort["id"], 5);

    standin.close_stdin();
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(observation) = read_observation()
            && !observation["lifecycle"]["stdinClosed"].is_null()
        {
            assert!(observation["lifecycle"]["exited"].is_null());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for legacy stdinClosed observation"
        );
        thread::sleep(Duration::from_millis(5));
    }
    standin.child.kill().expect("kill stand-in");
    let _ = standin.child.wait();
    guard.force_kill_all();
    guard.wait_all_dead();

    let observation = read_observation().expect("final legacy observation");
    assert!(observation["flags"]["mode"].is_null());
    assert!(observation["lifecycle"]["exited"].is_null());
    #[cfg(unix)]
    {
        let mode = fs::metadata(&observation_path)
            .expect("legacy observation metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn omp_launch_absent_scenario_uses_defaults_and_writes_observation() {
    let world = OmpWorld::new();

    let mut standin = world.spawn();
    let ready = standin.recv_json();
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["protocolVersion"], 1);
    assert_eq!(ready["supportedProtocolVersions"], json!([1, 2]));

    standin.send_json(&json!({
        "type": "negotiate_protocol",
        "id": 1,
        "protocolVersion": 2,
    }));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "negotiate_protocol_result",
            "id": 1,
            "success": true,
            "protocolVersion": 2,
        })
    );
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    let observation = world.read_observation();
    assert_eq!(observation["descendantPids"], json!([]));
    assert!(
        observation["lifecycle"]["started"]["seq"]
            .as_u64()
            .is_some()
    );
    assert!(
        observation["lifecycle"]["stdinClosed"]["seq"]
            .as_u64()
            .is_some()
    );
    assert_eq!(observation["lifecycle"]["exited"]["code"], 0);
    assert!(!world.observation_text().contains(SENTINEL_KEY));
}

#[test]
fn omp_observation_records_repeated_and_unknown_args() {
    let world = OmpWorld::new();
    let resume_path = world._dir.path().join("resume.jsonl");
    let mut args = world.args();
    args.extend([
        "--tools".to_string(),
        "read,bash".to_string(),
        "--resume".to_string(),
        resume_path.to_string_lossy().into_owned(),
        "--model".to_string(),
        "deepseek/deepseek-reasoner".to_string(),
        "--future-flag".to_string(),
        "future-value".to_string(),
        "--unknown=thing".to_string(),
    ]);

    let mut standin = world.spawn_with_args(&args);
    assert_eq!(standin.recv_json()["type"], "ready");
    standin.send_json(&json!({"type": "abort", "id": 3}));
    assert_eq!(standin.recv_json()["type"], "abort_result");
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    let observation = world.read_observation();
    assert_eq!(
        observation["argv"],
        json!(args.iter().map(String::as_str).collect::<Vec<_>>())
    );
    assert_eq!(observation["flags"]["model"], "deepseek/deepseek-chat");
    assert_eq!(observation["flags"]["tools"], "read,bash");
    assert_eq!(
        observation["flags"]["resume"],
        resume_path.to_string_lossy().as_ref()
    );
    let repeated = observation["repeatedArgs"]
        .as_array()
        .expect("repeatedArgs");
    assert!(
        repeated.contains(&json!("--model")),
        "repeatedArgs {repeated:?}"
    );
    assert!(
        repeated.contains(&json!("deepseek/deepseek-reasoner")),
        "repeatedArgs {repeated:?}"
    );
    let unknown = observation["unknownArgs"].as_array().expect("unknownArgs");
    assert!(
        unknown.contains(&json!("--future-flag")),
        "unknownArgs {unknown:?}"
    );
    assert!(
        unknown.contains(&json!("future-value")),
        "unknownArgs {unknown:?}"
    );
    assert!(
        unknown.contains(&json!("--unknown=thing")),
        "unknownArgs {unknown:?}"
    );
}

#[test]
fn omp_malformed_launch_arguments_exit_2_without_leaking_env() {
    let world = OmpWorld::new();
    for args in [
        vec!["--mode"],
        vec!["--mode", "rpc", "--model"],
        vec!["--mode", "rpc", "--no-ui=true"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"))
            .args(&args)
            .env_clear()
            .env("HOME", &world.home)
            .env("DEEPSEEK_API_KEY", SENTINEL_KEY)
            .output()
            .expect("run stand-in");
        assert_eq!(output.status.code(), Some(2), "args {args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.trim().is_empty(), "args {args:?}");
        assert!(
            !stderr.contains(SENTINEL_KEY),
            "stderr leaked sentinel for args {args:?}"
        );
    }
    assert!(!world.observation_path().exists());
}

#[test]
fn omp_scenario_observation_path_overrides_default_location() {
    let world = OmpWorld::new();
    let custom = world._dir.path().join("custom-observation.json");
    world.write_scenario(&json!({
        "observationPath": custom.to_string_lossy(),
    }));

    let mut standin = world.spawn();
    assert_eq!(standin.recv_json()["type"], "ready");
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    assert!(!world.observation_path().exists());
    let bytes = fs::read(&custom).expect("custom observation written");
    let observation: Value = serde_json::from_slice(&bytes).expect("custom observation JSON");
    assert_eq!(observation["lifecycle"]["exited"]["code"], 0);
    #[cfg(unix)]
    {
        let mode = fs::metadata(&custom)
            .expect("custom observation metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn omp_home_falls_back_to_system_prompt_parent_when_home_env_absent() {
    let world = OmpWorld::new();
    let root = world._dir.path();
    fs::write(
        root.join("standin-scenario.json"),
        serde_json::to_vec(&json!({
            "getState": {"dumpTools": ["fallback-home"]},
        }))
        .expect("serialize fallback scenario"),
    )
    .expect("write fallback scenario");

    let mut command = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"));
    command
        .args(world.args())
        .current_dir(&world.cwd)
        .env_clear()
        .env("DEEPSEEK_API_KEY", SENTINEL_KEY)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut standin = Standin::from_command(command);
    assert_eq!(standin.recv_json()["type"], "ready");
    standin.send_json(&json!({"type": "get_state", "id": 1}));
    assert_eq!(standin.recv_json()["dumpTools"], json!(["fallback-home"]));
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    let bytes = fs::read(root.join("standin-observation.json")).expect("fallback observation");
    let observation: Value = serde_json::from_slice(&bytes).expect("fallback observation JSON");
    assert_eq!(
        observed_env_keys_without_runtime_injected(&observation),
        vec!["DEEPSEEK_API_KEY"]
    );
    let paths = observation["observedPaths"]
        .as_array()
        .expect("observedPaths array");
    let home = paths
        .iter()
        .find(|entry| entry["name"] == "home")
        .expect("home observed path");
    assert_eq!(home["path"], root.to_string_lossy().as_ref());
}

#[test]
fn omp_spawn_descendant_records_live_pids_that_survive_parent_exit() {
    let world = OmpWorld::new();
    world.write_scenario(&json!({
        "spawnDescendant": true,
        "descendantDelayMs": 20,
    }));

    let mut standin = world.spawn();
    assert_eq!(standin.recv_json()["type"], "ready");

    let observation = world.read_observation();
    let pids = descendant_pids(&observation);
    assert_eq!(pids.len(), 2, "default depth spawns child and grandchild");
    let guard = DescendantGuard::new(pids.clone());
    for pid in &pids {
        assert!(pid_alive(*pid), "descendant {pid} should be alive");
    }
    assert!(!world.observation_text().contains(SENTINEL_KEY));

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
    for pid in &pids {
        assert!(
            pid_alive(*pid),
            "descendant {pid} should outlive the stand-in"
        );
    }

    guard.force_kill_all();
    guard.wait_all_dead();
    for pid in &pids {
        assert!(
            !pid_alive(*pid),
            "descendant {pid} should be dead after kill"
        );
    }
}

#[test]
fn omp_descendant_on_stdin_close_spawns_after_stdin_closes() {
    let world = OmpWorld::new();
    world.write_scenario(&json!({"descendantOnStdinClose": true}));

    let mut standin = world.spawn();
    assert_eq!(standin.recv_json()["type"], "ready");
    assert_eq!(descendant_pids(&world.read_observation()).len(), 0);

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    let observation = world.read_observation();
    let pids = descendant_pids(&observation);
    assert_eq!(pids.len(), 2);
    assert!(
        observation["lifecycle"]["stdinClosed"]["seq"]
            .as_u64()
            .is_some()
    );
    let guard = DescendantGuard::new(pids.clone());
    for pid in &pids {
        assert!(pid_alive(*pid), "descendant {pid} should be alive");
    }
    guard.force_kill_all();
    guard.wait_all_dead();
}

#[test]
fn omp_ignore_stdin_close_keeps_standin_alive_until_killed() {
    let world = OmpWorld::new();
    world.write_scenario(&json!({"ignoreStdinClose": true}));

    let mut standin = world.spawn();
    assert_eq!(standin.recv_json()["type"], "ready");
    standin.close_stdin();

    let observation = world
        .wait_for_observation(|observation| !observation["lifecycle"]["stdinClosed"].is_null());
    assert!(observation["lifecycle"]["exited"].is_null());
    thread::sleep(Duration::from_millis(100));
    assert!(
        standin.child.try_wait().expect("try_wait").is_none(),
        "stand-in exited despite ignoreStdinClose"
    );

    standin.child.kill().expect("kill stand-in");
    let status = standin.child.wait().expect("wait killed stand-in");
    assert!(!status.success());

    let observation = world.read_observation();
    assert!(
        observation["lifecycle"]["stdinClosed"]
            .as_object()
            .is_some()
    );
    assert!(observation["lifecycle"]["exited"].is_null());
}

#[test]
fn omp_stay_alive_after_stdin_close_honors_delay_before_exit() {
    let world = OmpWorld::new();
    world.write_scenario(&json!({"stayAliveAfterStdinCloseMs": 1000}));

    let mut standin = world.spawn();
    assert_eq!(standin.recv_json()["type"], "ready");
    standin.close_stdin();

    world.wait_for_observation(|observation| !observation["lifecycle"]["stdinClosed"].is_null());
    assert!(
        standin.child.try_wait().expect("try_wait").is_none(),
        "stand-in exited before stayAliveAfterStdinCloseMs elapsed"
    );
    assert_eq!(standin.wait_exit().code(), Some(0));

    let observation = world.read_observation();
    let stdin_closed_seq = observation["lifecycle"]["stdinClosed"]["seq"]
        .as_u64()
        .expect("stdinClosed seq");
    let exited_seq = observation["lifecycle"]["exited"]["seq"]
        .as_u64()
        .expect("exited seq");
    assert!(stdin_closed_seq < exited_seq);
    assert_eq!(observation["lifecycle"]["exited"]["code"], 0);
}

#[test]
fn default_ready_frame_and_control_acks_echo_ids() {
    let mut standin = Standin::spawn_default();

    let ready = standin.recv_json();
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["protocolVersion"], 1);
    assert_eq!(ready["supportedProtocolVersions"], json!([1, 2]));
    assert_eq!(ready["maxFrameBytes"], 1048576);
    assert_eq!(ready["maxReassembledFrameBytes"], 67108864);

    standin.send_json(&json!({
        "type": "negotiate_protocol",
        "id": 7,
        "protocolVersion": 2,
    }));
    let negotiated = standin.recv_json();
    assert_eq!(
        negotiated,
        json!({
            "type": "negotiate_protocol_result",
            "id": 7,
            "success": true,
            "protocolVersion": 2,
        })
    );

    standin.send_json(&json!({"type": "get_state", "id": 8}));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "get_state_result",
            "id": 8,
            "success": true,
            "dumpTools": [],
        })
    );

    standin.send_json(&json!({
        "type": "set_host_tools",
        "id": 9,
        "tools": [{"name": "read_file"}, {"name": "search"}],
    }));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "set_host_tools_result",
            "id": 9,
            "success": true,
            "toolNames": ["read_file", "search"],
        })
    );

    standin.send_json(&json!({"type": "abort", "id": 10}));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "abort_result",
            "id": 10,
            "success": true,
        })
    );

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

fn scenario_file(dir: &tempfile::TempDir, scenario: &Value) -> String {
    let path = dir.path().join("scenario.json");
    fs::write(&path, serde_json::to_vec(scenario).unwrap()).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn scenario_config_overrides_ready_dump_tools_tool_names_and_refusals() {
    let mut standin = Standin::spawn_scenario(&json!({
        "readyFrame": {
            "type": "ready",
            "protocolVersion": 2,
            "supportedProtocolVersions": [2],
            "maxFrameBytes": 4096,
            "maxReassembledFrameBytes": 8192,
        },
        "negotiate": {"reply": "refuse"},
        "getState": {"reply": "refuse", "dumpTools": [{"name": "custom_tool"}]},
        "setHostTools": {"toolNames": ["pinned_a", "pinned_b"]},
    }));

    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "ready",
            "protocolVersion": 2,
            "supportedProtocolVersions": [2],
            "maxFrameBytes": 4096,
            "maxReassembledFrameBytes": 8192,
        })
    );

    standin.send_json(&json!({"type": "negotiate_protocol", "id": 1}));
    let negotiate = standin.recv_json();
    assert_eq!(negotiate["type"], "negotiate_protocol_result");
    assert_eq!(negotiate["id"], 1);
    assert_eq!(negotiate["success"], false);
    assert!(
        negotiate["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );

    standin.send_json(&json!({"type": "get_state", "id": 2}));
    let state = standin.recv_json();
    assert_eq!(state["type"], "get_state_result");
    assert_eq!(state["id"], 2);
    assert_eq!(state["success"], false);
    assert_eq!(state["dumpTools"], json!([{"name": "custom_tool"}]));
    assert!(
        state["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );

    standin.send_json(&json!({
        "type": "set_host_tools",
        "id": 3,
        "tools": [{"name": "ignored"}],
    }));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "set_host_tools_result",
            "id": 3,
            "success": true,
            "toolNames": ["pinned_a", "pinned_b"],
        })
    );
}

#[test]
fn ignored_control_commands_emit_no_response() {
    let mut standin = Standin::spawn_scenario(&json!({
        "negotiate": {"reply": "ignore"},
        "getState": {"reply": "ignore"},
        "setHostTools": {"reply": "ignore"},
    }));

    standin.recv_json();
    standin.send_json(&json!({"type": "negotiate_protocol", "id": 1}));
    standin.send_json(&json!({"type": "get_state", "id": 2}));
    standin.send_json(&json!({"type": "set_host_tools", "id": 3, "tools": []}));
    standin.send_json(&json!({"type": "abort", "id": 4}));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "abort_result",
            "id": 4,
            "success": true,
        })
    );
}

#[test]
fn control_delay_waits_before_acknowledging() {
    const ABORT_DELAY_MS: u64 = 150;
    let dir = tempfile::tempdir().expect("tempdir");
    let observation_path = dir.path().join("observation.json");
    let mut standin = Standin::spawn_scenario(&json!({
        "observationPath": observation_path.to_string_lossy(),
        "abort": {"delayMs": ABORT_DELAY_MS},
        "onCommand": {
            "abort": [{"op": "emit", "frame": {"type": "notice", "message": "after-abort"}}],
        },
    }));
    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({"type": "abort", "id": 1}));
    let response = standin.recv_json();
    assert_eq!(response["type"], "abort_result");
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "after-abort"})
    );
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    let observation = wait_for_observation_file(&observation_path, |observation| {
        observation["lifecycle"]["exited"].is_object()
    });
    let command_at = observation["lifecycle"]["controlCommands"][0]["atMs"]
        .as_u64()
        .expect("abort command atMs");
    let step_at = observation["lifecycle"]["steps"][0]["atMs"]
        .as_u64()
        .expect("post-abort step atMs");
    let elapsed = step_at.saturating_sub(command_at);
    assert!(
        elapsed >= ABORT_DELAY_MS,
        "abort acknowledged in {elapsed}ms, expected at least {ABORT_DELAY_MS}ms"
    );
}

#[test]
fn scenario_path_from_env_is_used_when_no_argument() {
    let dir = tempfile::tempdir().unwrap();
    let path = scenario_file(
        &dir,
        &json!({
            "getState": {"dumpTools": ["env_tool"]},
        }),
    );
    let mut standin = Standin::spawn_with_env(&path);
    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({"type": "get_state", "id": 1}));
    let state = standin.recv_json();
    assert_eq!(state["success"], true);
    assert_eq!(state["dumpTools"], json!(["env_tool"]));
}

#[test]
fn scenario_path_argument_takes_precedence_over_env() {
    let dir = tempfile::tempdir().unwrap();
    let env_path = scenario_file(&dir, &json!({"getState": {"dumpTools": ["from_env"]}}));
    let arg_dir = tempfile::tempdir().unwrap();
    let arg_path = scenario_file(&arg_dir, &json!({"getState": {"dumpTools": ["from_arg"]}}));

    let mut standin = Standin::spawn_command(&[&arg_path], Some(&env_path));
    standin.recv_json();

    standin.send_json(&json!({"type": "get_state", "id": 1}));
    assert_eq!(standin.recv_json()["dumpTools"], json!(["from_arg"]));
}

#[test]
fn startup_errors_exit_2_with_concise_stderr() {
    let bin = env!("CARGO_BIN_EXE_tessik-omp-standin");

    let missing = Command::new(bin)
        .arg("/definitely/not/a/real/scenario.json")
        .env_remove("TESSIK_OMP_STANDIN_SCENARIO")
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    assert!(!missing.stderr.is_empty());

    let dir = tempfile::tempdir().unwrap();
    let malformed_path = dir.path().join("malformed.json");
    fs::write(&malformed_path, b"{").unwrap();
    let malformed = Command::new(bin)
        .arg(&malformed_path)
        .env_remove("TESSIK_OMP_STANDIN_SCENARIO")
        .output()
        .unwrap();
    assert_eq!(malformed.status.code(), Some(2));
    assert!(!malformed.stderr.is_empty());

    let unknown_path = dir.path().join("unknown.json");
    fs::write(&unknown_path, br#"{"notAField": true}"#).unwrap();
    let unknown = Command::new(bin)
        .arg(&unknown_path)
        .env_remove("TESSIK_OMP_STANDIN_SCENARIO")
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    assert!(!unknown.stderr.is_empty());
}

#[test]
fn ready_delay_and_emit_ready_false_are_honored() {
    const READY_DELAY_MS: u64 = 150;
    let dir = tempfile::tempdir().expect("tempdir");
    let observation_path = dir.path().join("observation.json");
    let mut delayed = Standin::spawn_scenario(&json!({
        "readyDelayMs": READY_DELAY_MS,
        "readStdin": false,
        "observationPath": observation_path.to_string_lossy(),
    }));
    assert_eq!(delayed.recv_json()["type"], "ready");
    let observation = wait_for_observation_file(&observation_path, |observation| {
        observation["lifecycle"]["ready"].is_object()
    });
    let started_at = observation["lifecycle"]["started"]["atMs"]
        .as_u64()
        .expect("started atMs");
    let ready_at = observation["lifecycle"]["ready"]["atMs"]
        .as_u64()
        .expect("ready atMs");
    let ready_delay_ms = ready_at.saturating_sub(started_at);
    assert!(
        ready_delay_ms >= READY_DELAY_MS,
        "ready emitted {ready_delay_ms}ms after start, expected at least {READY_DELAY_MS}ms"
    );
    assert!(
        delayed.child.try_wait().expect("try_wait").is_none(),
        "stand-in exited while parked"
    );

    let silent = Standin::spawn_scenario(&json!({
        "emitReady": false,
        "readStdin": false,
        "steps": [{"op": "emit", "frame": {"type": "notice", "message": "no-ready"}}],
    }));
    assert_eq!(
        silent.recv_json(),
        json!({"type": "notice", "message": "no-ready"})
    );
}

#[test]
fn steps_emit_frames_and_raw_malformed_lines_in_order() {
    let standin = Standin::spawn_scenario(&json!({
        "readStdin": false,
        "steps": [
            {"op": "emit", "frame": {"type": "future_event", "payload": {"x": 1}}},
            {"op": "emitLine", "line": "{not valid json"},
            {"op": "emit", "frame": {"type": "notice", "message": "after-malformed"}},
        ],
    }));

    assert_eq!(standin.recv_json()["type"], "ready");
    assert_eq!(
        standin.recv_json(),
        json!({"type": "future_event", "payload": {"x": 1}})
    );
    assert_eq!(standin.recv_line(), "{not valid json");
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "after-malformed"})
    );
}

#[test]
fn emit_oversize_writes_valid_json_line_at_least_requested_bytes() {
    let requested = 1_100_000;
    let standin = Standin::spawn_scenario(&json!({
        "readStdin": false,
        "steps": [{"op": "emitOversize", "bytes": requested}],
    }));

    assert_eq!(standin.recv_json()["type"], "ready");
    let line = standin.recv_line();
    assert!(
        line.len() >= requested,
        "oversize line was only {} bytes",
        line.len()
    );
    let frame: Value = serde_json::from_str(&line).expect("oversize line is valid JSON");
    assert_eq!(frame["type"], "message_update");
    assert!(frame["data"].as_str().is_some_and(|data| !data.is_empty()));
}

#[test]
fn emit_chunks_splits_compact_frame_into_rpc_chunks() {
    let frame = json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "content": "chunked payload ".repeat(40),
        },
    });
    let standin = Standin::spawn_scenario(&json!({
        "readStdin": false,
        "steps": [{
            "op": "emitChunks",
            "chunkId": "chunk-1",
            "frame": frame,
            "chunkSize": 64,
        }],
    }));

    assert_eq!(standin.recv_json()["type"], "ready");

    let mut chunks = Vec::new();
    let mut total = None;
    loop {
        let chunk = standin.recv_json();
        assert_eq!(chunk["type"], "rpc_chunk");
        assert_eq!(chunk["chunkId"], "chunk-1");
        let chunk_total = chunk["total"].as_u64().expect("total") as usize;
        let index = chunk["index"].as_u64().expect("index") as usize;
        assert!(
            chunk_total > 1,
            "expected multiple chunks, got {chunk_total}"
        );
        if let Some(existing) = total {
            assert_eq!(existing, chunk_total);
        } else {
            total = Some(chunk_total);
        }
        assert_eq!(index, chunks.len());
        chunks.push(chunk);
        if chunks.len() == chunk_total {
            break;
        }
    }

    let mut decoded = Vec::new();
    for chunk in &chunks {
        let data = chunk["data"].as_str().expect("chunk data");
        decoded.extend(STANDARD.decode(data).expect("base64 chunk data"));
    }
    let expected = serde_json::to_vec(&frame).unwrap();
    assert_eq!(decoded, expected);
}

#[test]
fn host_tool_call_step_delay_and_crash_exit_code() {
    const STEP_DELAY_MS: u64 = 150;
    let dir = tempfile::tempdir().expect("tempdir");
    let observation_path = dir.path().join("observation.json");
    let mut standin = Standin::spawn_scenario(&json!({
        "observationPath": observation_path.to_string_lossy(),
        "steps": [
            {
                "op": "emitHostToolCall",
                "id": "call-1",
                "toolCallId": "tool-call-1",
                "toolName": "read_file",
                "arguments": {"path": "notes.txt"},
            },
            {"op": "delay", "ms": STEP_DELAY_MS},
            {"op": "emit", "frame": {"type": "notice", "message": "after-delay"}},
        ],
    }));

    assert_eq!(standin.recv_json()["type"], "ready");
    let tool_call = standin.recv_json();
    assert_eq!(
        tool_call,
        json!({
            "type": "host_tool_call",
            "id": "call-1",
            "toolCallId": "tool-call-1",
            "toolName": "read_file",
            "arguments": {"path": "notes.txt"},
        })
    );
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "after-delay"})
    );
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    let observation = wait_for_observation_file(&observation_path, |observation| {
        observation["lifecycle"]["exited"].is_object()
    });
    let steps = observation["lifecycle"]["steps"]
        .as_array()
        .expect("steps array");
    let ops: Vec<&str> = steps
        .iter()
        .map(|step| step["op"].as_str().expect("step op"))
        .collect();
    assert_eq!(ops, vec!["emitHostToolCall", "delay", "emit"]);
    let delay_at = steps[1]["atMs"].as_u64().expect("delay atMs");
    let notice_at = steps[2]["atMs"].as_u64().expect("emit atMs");
    let elapsed = notice_at.saturating_sub(delay_at);
    assert!(
        elapsed >= STEP_DELAY_MS,
        "notice emitted {elapsed}ms after delay started, expected at least {STEP_DELAY_MS}ms"
    );

    let mut crashing = Standin::spawn_scenario(&json!({
        "readStdin": false,
        "steps": [
            {"op": "emit", "frame": {"type": "notice", "message": "before-crash"}},
            {"op": "crash", "code": 7},
        ],
    }));
    assert_eq!(crashing.recv_json()["type"], "ready");
    assert_eq!(
        crashing.recv_json(),
        json!({"type": "notice", "message": "before-crash"})
    );
    assert_eq!(crashing.wait_exit().code(), Some(7));
}

#[test]
fn read_stdin_false_parks_after_initial_steps() {
    let mut standin = Standin::spawn_scenario(&json!({
        "readStdin": false,
        "steps": [{"op": "emit", "frame": {"type": "notice", "message": "parked"}}],
    }));

    assert_eq!(standin.recv_json()["type"], "ready");
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "parked"})
    );
    standin.send_json(&json!({"type": "abort", "id": 1}));
    standin.expect_no_line(Duration::from_millis(50));
    assert!(
        standin.child.try_wait().expect("try_wait").is_none(),
        "stand-in exited while parked"
    );
}

#[test]
fn prompt_drives_host_tool_call_and_host_tool_result_follow_up() {
    let mut standin = Standin::spawn_scenario(&json!({
        "onCommand": {
            "prompt": [{
                "op": "emitHostToolCall",
                "id": "call-42",
                "toolCallId": "tool-call-42",
                "toolName": "read_file",
                "arguments": {"path": "README.md"},
            }],
            "host_tool_result": [{
                "op": "emit",
                "frame": {"type": "message_update", "data": {"text": "tool result received"}},
            }],
        },
    }));

    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({
        "type": "prompt",
        "id": 11,
        "prompt": "read the readme",
    }));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "host_tool_call",
            "id": "call-42",
            "toolCallId": "tool-call-42",
            "toolName": "read_file",
            "arguments": {"path": "README.md"},
        })
    );

    standin.send_json(&json!({
        "type": "host_tool_result",
        "id": "call-42",
        "toolCallId": "tool-call-42",
        "content": [{"type": "text", "text": "hello"}],
    }));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "message_update",
            "data": {"text": "tool result received"},
        })
    );

    standin.send_json(&json!({"type": "abort", "id": 12}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "abort_result", "id": 12, "success": true})
    );
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn on_command_sequence_consumes_one_batch_per_invocation() {
    let mut standin = Standin::spawn_scenario(&json!({
        "onCommandSequence": {
            "prompt": [
                [{"op": "emit", "frame": {"type": "notice", "message": "first-batch"}}],
                [{"op": "emit", "frame": {"type": "notice", "message": "second-batch"}}],
            ],
        },
    }));

    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({"type": "prompt", "id": 1, "message": "first"}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "first-batch"})
    );

    standin.send_json(&json!({"type": "prompt", "id": 2, "message": "second"}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "second-batch"})
    );

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn on_command_still_replays_for_repeated_commands() {
    let mut standin = Standin::spawn_scenario(&json!({
        "onCommand": {
            "prompt": [{"op": "emit", "frame": {"type": "notice", "message": "replayed"}}],
        },
    }));

    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({"type": "prompt", "id": 1, "message": "first"}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "replayed"})
    );
    standin.send_json(&json!({"type": "prompt", "id": 2, "message": "second"}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "replayed"})
    );

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn on_command_sequence_falls_back_to_on_command_after_exhaustion() {
    let mut standin = Standin::spawn_scenario(&json!({
        "onCommandSequence": {
            "prompt": [
                [{"op": "emit", "frame": {"type": "notice", "message": "scripted"}}],
            ],
        },
        "onCommand": {
            "prompt": [{"op": "emit", "frame": {"type": "notice", "message": "fallback"}}],
        },
    }));

    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({"type": "prompt", "id": 1, "message": "first"}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "scripted"})
    );
    standin.send_json(&json!({"type": "prompt", "id": 2, "message": "second"}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "fallback"})
    );
    standin.send_json(&json!({"type": "prompt", "id": 3, "message": "third"}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "fallback"})
    );

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn on_command_runs_after_control_ack_and_for_unknown_commands() {
    let mut standin = Standin::spawn_scenario(&json!({
        "onCommand": {
            "negotiate_protocol": [{
                "op": "emit",
                "frame": {"type": "notice", "message": "after-negotiate"},
            }],
            "custom_event": [{
                "op": "emit",
                "frame": {"type": "notice", "message": "custom-triggered"},
            }],
        },
    }));

    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({"type": "negotiate_protocol", "id": 1}));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "negotiate_protocol_result",
            "id": 1,
            "success": true,
            "protocolVersion": 2,
        })
    );
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "after-negotiate"})
    );

    standin.send_json(&json!({"type": "custom_event", "id": 2}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "custom-triggered"})
    );

    standin.send_json(&json!({"type": "unconfigured_command", "id": 3}));
    standin.send_json(&json!({"type": "abort", "id": 4}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "abort_result", "id": 4, "success": true})
    );
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn stateful_tool_surface_replaces_whole_map_and_observes_full_definitions() {
    let world = OmpWorld::new();
    let builtins = json!([
        {"name": "read"},
        {"name": "bash"},
        {"name": "edit"},
        {"name": "write"},
    ]);
    let defs_a = json!([
        {
            "name": "read_guidance",
            "description": "Read standing guidance",
            "parameters": {"type": "object", "properties": {"section": {"type": "string"}}},
        },
        {
            "name": "create_card",
            "description": "Create a card",
            "parameters": {"type": "object", "properties": {"body": {"type": "string"}}},
        },
    ]);
    let defs_b = json!([
        {
            "name": "submit_report",
            "description": "Submit a report",
            "parameters": {"type": "object", "properties": {"summary": {"type": "string"}}},
        },
    ]);
    world.write_scenario(&json!({
        "getState": {
            "statefulTools": true,
            "builtinTools": builtins,
        },
    }));

    let mut standin = world.spawn();
    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({"type": "get_state", "id": 1}));
    assert_eq!(standin.recv_json()["dumpTools"], builtins);

    standin.send_json(&json!({"type": "set_host_tools", "id": 2, "tools": defs_a}));
    assert_eq!(
        standin.recv_json()["toolNames"],
        json!(["read_guidance", "create_card"])
    );

    standin.send_json(&json!({"type": "get_state", "id": 3}));
    let state_a = standin.recv_json();
    let dump_a = state_a["dumpTools"].as_array().expect("dumpTools array");
    assert_eq!(dump_a.len(), 6);
    assert_eq!(dump_a[4]["name"], "read_guidance");
    assert_eq!(dump_a[4]["schemaHash"], canonical_schema_hash(&defs_a[0]));
    assert_eq!(dump_a[5]["name"], "create_card");
    assert_eq!(dump_a[5]["schemaHash"], canonical_schema_hash(&defs_a[1]));

    standin.send_json(&json!({"type": "set_host_tools", "id": 4, "tools": defs_b}));
    assert_eq!(standin.recv_json()["toolNames"], json!(["submit_report"]));
    standin.send_json(&json!({"type": "get_state", "id": 5}));
    let state_b = standin.recv_json();
    let dump_b = state_b["dumpTools"].as_array().expect("dumpTools array");
    assert_eq!(dump_b.len(), 5);
    assert_eq!(dump_b[4]["name"], "submit_report");
    assert_eq!(dump_b[4]["schemaHash"], canonical_schema_hash(&defs_b[0]));
    assert!(
        dump_b
            .iter()
            .all(|entry| entry["name"] != "read_guidance" && entry["name"] != "create_card")
    );

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    let observation = world.read_observation();
    assert!(observation["pid"].as_u64().is_some());
    let commands = observation["lifecycle"]["controlCommands"]
        .as_array()
        .expect("controlCommands array");
    let set_commands: Vec<&Value> = commands
        .iter()
        .filter(|entry| entry["type"] == "set_host_tools")
        .collect();
    assert_eq!(set_commands.len(), 2);
    assert_eq!(set_commands[0]["tools"], defs_a);
    assert_eq!(set_commands[1]["tools"], defs_b);
}

#[test]
fn stateful_tool_surface_honors_omissions_and_schema_hash_overrides() {
    let world = OmpWorld::new();
    world.write_scenario(&json!({
        "getState": {
            "statefulTools": true,
            "builtinTools": [],
            "omitHostTools": ["hidden_tool"],
            "schemaHashOverrides": {"pinned_tool": "override-hash"},
        },
    }));

    let mut standin = world.spawn();
    assert_eq!(standin.recv_json()["type"], "ready");
    standin.send_json(&json!({
        "type": "set_host_tools",
        "id": 1,
        "tools": [
            {"name": "pinned_tool", "description": "Pinned", "parameters": {"type": "object"}},
            {"name": "hidden_tool", "description": "Hidden", "parameters": {"type": "object"}},
        ],
    }));
    assert_eq!(
        standin.recv_json()["toolNames"],
        json!(["pinned_tool", "hidden_tool"])
    );
    standin.send_json(&json!({"type": "get_state", "id": 2}));
    assert_eq!(
        standin.recv_json()["dumpTools"],
        json!([{"name": "pinned_tool", "schemaHash": "override-hash"}])
    );
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn omp_fresh_launches_materialize_distinct_native_session_files() {
    let world = OmpWorld::new();

    let mut first = world.spawn();
    assert_eq!(first.recv_json()["type"], "ready");
    first.send_json(&json!({"type": "get_state", "id": 1}));
    let state = first.recv_json();
    assert_eq!(state["type"], "get_state_result");
    assert_eq!(state["success"], true);
    let first_file = state["sessionFile"].as_str().expect("sessionFile string");
    assert_eq!(state["sessionId"], "standin-native-1");
    let first_path = PathBuf::from(first_file);
    assert!(first_path.is_absolute());
    assert_eq!(
        first_path,
        world.session_dir.join("native-1.jsonl"),
        "first fresh session file"
    );
    assert_eq!(
        fs::canonicalize(first_path.parent().unwrap()).unwrap(),
        fs::canonicalize(&world.session_dir).unwrap()
    );
    let text = fs::read_to_string(&first_path).expect("read native session file");
    assert_eq!(text.lines().count(), 1);
    let header: Value = serde_json::from_str(text.trim()).expect("valid header JSON");
    assert_eq!(header["type"], "session");
    assert_eq!(header["id"], "standin-native-1");
    assert_eq!(header["cwd"], world.cwd.to_string_lossy().as_ref());
    first.close_stdin();
    assert_eq!(first.wait_exit().code(), Some(0));

    let mut second = world.spawn();
    assert_eq!(second.recv_json()["type"], "ready");
    second.send_json(&json!({"type": "get_state", "id": 2}));
    let state = second.recv_json();
    let second_file = state["sessionFile"].as_str().expect("sessionFile string");
    assert_eq!(state["sessionId"], "standin-native-2");
    let second_path = PathBuf::from(second_file);
    assert_eq!(second_path, world.session_dir.join("native-2.jsonl"));
    assert_ne!(first_path, second_path);
    let header: Value =
        serde_json::from_str(fs::read_to_string(&second_path).unwrap().trim()).unwrap();
    assert_eq!(header["type"], "session");
    assert_eq!(header["id"], "standin-native-2");
    second.close_stdin();
    assert_eq!(second.wait_exit().code(), Some(0));
}

#[test]
fn omp_resume_launch_reuses_reported_path_without_creating_a_file() {
    let world = OmpWorld::new();
    let resume_path = world.session_dir.join("resumed.jsonl");
    fs::write(
        &resume_path,
        "{\"type\":\"session\",\"id\":\"resume-id\",\"cwd\":\"/w\"}\n",
    )
    .unwrap();
    let files_before: Vec<_> = fs::read_dir(&world.session_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();

    let mut args = world.args();
    args.push("--resume".to_string());
    args.push(resume_path.to_string_lossy().into_owned());
    let mut standin = world.spawn_with_args(&args);
    assert_eq!(standin.recv_json()["type"], "ready");
    standin.send_json(&json!({"type": "get_state", "id": 1}));
    let state = standin.recv_json();
    assert_eq!(state["success"], true);
    assert_eq!(state["sessionFile"], resume_path.to_string_lossy().as_ref());
    assert_eq!(state["sessionId"], "resume-id");
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    let files_after: Vec<_> = fs::read_dir(&world.session_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(files_before, files_after);
}

#[test]
fn omp_get_state_omit_session_file_keeps_session_id_and_dump_tools() {
    let world = OmpWorld::new();
    world.write_scenario(&json!({
        "omitSessionFile": true,
        "getState": {"dumpTools": [{"name": "kept"}]},
    }));

    let mut standin = world.spawn();
    assert_eq!(standin.recv_json()["type"], "ready");
    standin.send_json(&json!({"type": "get_state", "id": 1}));
    let state = standin.recv_json();
    assert_eq!(state["success"], true);
    assert_eq!(state["dumpTools"], json!([{"name": "kept"}]));
    assert_eq!(state["sessionId"], "standin-native-1");
    assert!(state.get("sessionFile").is_none(), "state {state}");
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn omp_failed_resume_writes_observation_history_and_exits_before_ready() {
    let world = OmpWorld::new();
    let history = world._dir.path().join("observation-history.jsonl");
    world.write_scenario(&json!({
        "failResume": true,
        "observationHistoryPath": history.to_string_lossy(),
    }));

    let resume_path = world.session_dir.join("native-1.jsonl");
    let mut args = world.args();
    args.push("--resume".to_string());
    args.push(resume_path.to_string_lossy().into_owned());
    let mut failed = world.spawn_with_args(&args);
    match failed.lines.recv_timeout(Duration::from_millis(200)) {
        Ok(line) => panic!("failed resume emitted unexpected stdout line: {line}"),
        Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {}
    }
    let status = failed.wait_exit();
    assert_ne!(status.code(), Some(0));
    assert_eq!(status.code(), Some(1));
    assert!(
        !resume_path.exists(),
        "failed resume must not materialize a native session file"
    );

    let lines: Vec<String> = fs::read_to_string(&history)
        .expect("history file")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(lines.len(), 1);
    let attempt: Value = serde_json::from_str(&lines[0]).expect("history line JSON");
    assert_eq!(
        attempt["flags"]["resume"],
        resume_path.to_string_lossy().as_ref()
    );
    assert_eq!(attempt["lifecycle"]["exited"]["code"], 1);
    assert!(attempt["lifecycle"]["ready"].is_null());
    let observation = world.read_observation();
    assert_eq!(observation["lifecycle"]["exited"]["code"], 1);
    assert!(observation["lifecycle"]["ready"].is_null());

    // Fresh launches on the same scenario still succeed and append a second row.
    let mut fresh = world.spawn();
    assert_eq!(fresh.recv_json()["type"], "ready");
    fresh.close_stdin();
    assert_eq!(fresh.wait_exit().code(), Some(0));
    assert!(world.session_dir.join("native-1.jsonl").is_file());
    let lines: Vec<String> = fs::read_to_string(&history)
        .expect("history file")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(lines.len(), 2);
    let success: Value = serde_json::from_str(&lines[1]).expect("second history line JSON");
    assert_eq!(success["lifecycle"]["exited"]["code"], 0);
    assert!(success["lifecycle"]["ready"].is_object());
}

#[test]
fn default_session_command_acks_echo_ids() {
    let mut standin = Standin::spawn_with_args(&[]);
    assert_eq!(standin.recv_json()["type"], "ready");

    let cases = [
        (
            json!({"type": "steer", "id": 1, "message": "steer"}),
            json!({"type": "steer_result", "id": 1, "success": true}),
        ),
        (
            json!({"type": "follow_up", "id": 2, "message": "later"}),
            json!({"type": "follow_up_result", "id": 2, "success": true}),
        ),
        (
            json!({"type": "compact", "id": 3}),
            json!({"type": "compact_result", "id": 3, "success": true}),
        ),
        (
            json!({"type": "set_model", "id": 4, "provider": "deepseek", "modelId": "deepseek-chat"}),
            json!({"type": "set_model_result", "id": 4, "success": true}),
        ),
        (
            json!({"type": "set_thinking_level", "id": 5, "level": "high"}),
            json!({"type": "set_thinking_level_result", "id": 5, "success": true}),
        ),
    ];
    for (command, expected) in cases {
        standin.send_json(&command);
        assert_eq!(standin.recv_json(), expected);
    }

    standin.send_json(&json!({"type": "prompt", "id": 6, "message": "hello"}));
    standin.send_json(&json!({"type": "abort", "id": 7}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "abort_result", "id": 7, "success": true})
    );

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn session_command_scenarios_support_refusal() {
    let mut standin = Standin::spawn_scenario(&json!({
        "steer": {"reply": "refuse"},
        "followUp": {"reply": "refuse"},
        "compact": {"reply": "refuse"},
        "setModel": {"reply": "refuse"},
        "setThinkingLevel": {"reply": "refuse"},
    }));
    assert_eq!(standin.recv_json()["type"], "ready");

    let cases = [
        (
            json!({"type": "steer", "id": 1, "message": "m"}),
            "steer_result",
        ),
        (
            json!({"type": "follow_up", "id": 2, "message": "m"}),
            "follow_up_result",
        ),
        (json!({"type": "compact", "id": 3}), "compact_result"),
        (
            json!({"type": "set_model", "id": 4, "provider": "p", "modelId": "m"}),
            "set_model_result",
        ),
        (
            json!({"type": "set_thinking_level", "id": 5, "level": "l"}),
            "set_thinking_level_result",
        ),
    ];
    for (command, frame_type) in cases {
        standin.send_json(&command);
        let response = standin.recv_json();
        let id = command["id"].clone();
        assert_eq!(
            response,
            json!({"type": frame_type, "id": id, "success": false, "error": "refused"})
        );
    }

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn session_command_scenarios_support_ignore() {
    let mut standin = Standin::spawn_scenario(&json!({
        "steer": {"reply": "ignore"},
        "followUp": {"reply": "ignore"},
        "compact": {"reply": "ignore"},
        "setModel": {"reply": "ignore"},
        "setThinkingLevel": {"reply": "ignore"},
    }));
    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({"type": "steer", "id": 1, "message": "m"}));
    standin.send_json(&json!({"type": "follow_up", "id": 2, "message": "m"}));
    standin.send_json(&json!({"type": "compact", "id": 3}));
    standin.send_json(&json!({"type": "set_model", "id": 4, "provider": "p", "modelId": "m"}));
    standin.send_json(&json!({"type": "set_thinking_level", "id": 5, "level": "l"}));
    standin.send_json(&json!({"type": "abort", "id": 6}));

    assert_eq!(
        standin.recv_json(),
        json!({"type": "abort_result", "id": 6, "success": true})
    );
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn session_command_scenarios_support_delay() {
    let mut standin = Standin::spawn_scenario(&json!({
        "steer": {"delayMs": 80},
        "followUp": {"delayMs": 80},
        "compact": {"delayMs": 80},
        "setModel": {"delayMs": 80},
        "setThinkingLevel": {"delayMs": 80},
    }));
    assert_eq!(standin.recv_json()["type"], "ready");

    let cases = [
        (
            json!({"type": "steer", "id": 1, "message": "m"}),
            "steer_result",
            1,
        ),
        (
            json!({"type": "follow_up", "id": 2, "message": "m"}),
            "follow_up_result",
            2,
        ),
        (json!({"type": "compact", "id": 3}), "compact_result", 3),
        (
            json!({"type": "set_model", "id": 4, "provider": "p", "modelId": "m"}),
            "set_model_result",
            4,
        ),
        (
            json!({"type": "set_thinking_level", "id": 5, "level": "l"}),
            "set_thinking_level_result",
            5,
        ),
    ];
    for (command, frame_type, id) in cases {
        standin.send_json(&command);
        assert_eq!(
            standin.recv_json(),
            json!({"type": frame_type, "id": id, "success": true})
        );
    }

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn observation_records_session_command_payload_fields() {
    let dir = tempfile::tempdir().expect("tempdir");
    let observation_path = dir.path().join("observation.json");
    let mut standin = Standin::spawn_scenario(&json!({
        "observationPath": observation_path.to_string_lossy(),
    }));
    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({
        "type": "prompt",
        "id": 1,
        "message": "hello",
        "images": [{"url": "https://example.invalid/image.png"}],
        "streamingBehavior": "steer",
    }));
    standin.send_json(&json!({"type": "steer", "id": 2, "message": "steer now"}));
    standin.send_json(&json!({"type": "follow_up", "id": 3, "message": "later"}));
    standin.send_json(&json!({
        "type": "compact",
        "id": 4,
        "customInstructions": "focus on tests",
    }));
    standin.send_json(&json!({
        "type": "set_model",
        "id": 5,
        "provider": "deepseek",
        "modelId": "deepseek-chat",
    }));
    standin.send_json(&json!({
        "type": "set_thinking_level",
        "id": 6,
        "level": "high",
    }));
    for _ in 0..5 {
        standin.recv_json();
    }

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    let bytes = fs::read(&observation_path).expect("observation file");
    let observation: Value = serde_json::from_slice(&bytes).expect("observation JSON");
    let commands = observation["lifecycle"]["controlCommands"]
        .as_array()
        .expect("controlCommands array");
    assert_eq!(commands.len(), 6);
    let find = |id: u64| {
        commands
            .iter()
            .find(|entry| entry["id"] == id)
            .unwrap_or_else(|| panic!("missing observed command id {id}"))
    };
    let assert_absent = |entry: &Value, fields: &[&str]| {
        let object = entry.as_object().expect("control command object");
        for field in fields {
            assert!(
                !object.contains_key(*field),
                "unexpected `{field}` field in {entry}"
            );
        }
    };

    let prompt = find(1);
    assert_eq!(prompt["type"], "prompt");
    assert_eq!(prompt["message"], "hello");
    assert_eq!(
        prompt["images"],
        json!([{"url": "https://example.invalid/image.png"}])
    );
    assert_eq!(prompt["streamingBehavior"], "steer");
    assert_absent(
        prompt,
        &[
            "customInstructions",
            "provider",
            "modelId",
            "level",
            "tools",
        ],
    );

    let steer = find(2);
    assert_eq!(steer["type"], "steer");
    assert_eq!(steer["message"], "steer now");
    assert_absent(
        steer,
        &[
            "images",
            "streamingBehavior",
            "customInstructions",
            "provider",
            "modelId",
            "level",
        ],
    );

    let follow_up = find(3);
    assert_eq!(follow_up["type"], "follow_up");
    assert_eq!(follow_up["message"], "later");
    assert_absent(follow_up, &["images", "customInstructions", "modelId"]);

    let compact = find(4);
    assert_eq!(compact["type"], "compact");
    assert_eq!(compact["customInstructions"], "focus on tests");
    assert_absent(
        compact,
        &["message", "images", "provider", "modelId", "level"],
    );

    let set_model = find(5);
    assert_eq!(set_model["type"], "set_model");
    assert_eq!(set_model["provider"], "deepseek");
    assert_eq!(set_model["modelId"], "deepseek-chat");
    assert_absent(set_model, &["message", "level", "customInstructions"]);

    let thinking = find(6);
    assert_eq!(thinking["type"], "set_thinking_level");
    assert_eq!(thinking["level"], "high");
    assert_absent(thinking, &["provider", "modelId", "message"]);
}
