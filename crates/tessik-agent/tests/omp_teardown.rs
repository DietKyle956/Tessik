//! Real-spawn teardown acceptance tests for OMP child connections.
//!
//! These exercise the public RPC connection seams with the stand-in binary:
//! graceful dispose abort/stdin-close ordering, forced process-tree teardown,
//! prompt EOF exit without waiting the full graceful window, immediate
//! dispose/drop, and bounded leftover reporting.

use std::fs;
use std::io;
use std::path::PathBuf;
#[cfg(windows)]
use std::process::Stdio;
use std::process::{Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tessik_agent::rpc::connection::{RpcChildHandle, RpcConnection};
use tessik_agent::rpc::limits::RpcLimits;
use tessik_agent::rpc::{DisposeOptions, DisposeOutcome, DisposeTiming};
use tessik_core::redaction::Redactor;

const TIMEOUT: Duration = Duration::from_secs(10);

struct StandinWorld {
    _dir: tempfile::TempDir,
    scenario_path: PathBuf,
    observation_path: PathBuf,
}

impl StandinWorld {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let scenario_path = dir.path().join("scenario.json");
        let observation_path = dir.path().join("observation.json");
        Self {
            _dir: dir,
            scenario_path,
            observation_path,
        }
    }

    fn write_scenario(&self, mut scenario: Value) {
        let object = scenario
            .as_object_mut()
            .expect("stand-in scenario must be a JSON object");
        object.insert(
            "observationPath".to_string(),
            json!(self.observation_path.to_string_lossy()),
        );
        fs::write(
            &self.scenario_path,
            serde_json::to_vec(&scenario).expect("serialize scenario"),
        )
        .expect("write scenario");
    }

    fn spawn(&self, limits: RpcLimits) -> RpcConnection {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"));
        command
            .arg(&self.scenario_path)
            .env_remove("TESSIK_OMP_STANDIN_SCENARIO");
        RpcConnection::spawn(command, limits, Redactor::default()).expect("spawn connection")
    }

    fn try_read_observation(&self) -> Option<Value> {
        let bytes = fs::read(&self.observation_path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn wait_for_observation(&self, predicate: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(observation) = self.try_read_observation()
                && predicate(&observation)
            {
                return observation;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for observation {}",
                self.observation_path.display()
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn recv_ready(connection: &RpcConnection) {
    let frame = connection
        .recv_frame_timeout(TIMEOUT)
        .expect("recv ready frame")
        .expect("ready frame within timeout");
    assert_eq!(frame["type"], "ready");
}

fn descendant_pids(observation: &Value) -> Vec<u32> {
    observation["descendantPids"]
        .as_array()
        .expect("descendantPids array")
        .iter()
        .map(|pid| u32::try_from(pid.as_u64().expect("pid number")).expect("pid fits u32"))
        .collect()
}

fn descendant_guard_from_observation(
    observation: &Value,
    expected: usize,
) -> (Vec<u32>, DescendantGuard) {
    let pids = descendant_pids(observation);
    assert_eq!(
        pids.len(),
        expected,
        "default descendant depth should record child and grandchild: {pids:?}"
    );
    let guard = DescendantGuard::new(pids.clone());
    for pid in &pids {
        assert!(pid_alive(*pid), "descendant {pid} should be alive");
    }
    (pids, guard)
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
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    match kill(Pid::from_raw(pid as i32), None) {
        Ok(()) | Err(Errno::EPERM) => true,
        Err(_) => false,
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut exit_code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        ok != 0 && exit_code == STILL_ACTIVE as u32
    }
}

#[cfg(not(any(unix, windows)))]
fn pid_alive(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn force_kill(pid: u32) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    let _ = kill(Pid::from_raw(pid as i32), Signal::SIGKILL);
}

#[cfg(windows)]
fn force_kill(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F", "/T"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(any(unix, windows)))]
fn force_kill(_pid: u32) {}

struct DescendantGuard {
    pids: Vec<u32>,
}

impl DescendantGuard {
    fn new(pids: Vec<u32>) -> Self {
        Self { pids }
    }

    fn pids(&self) -> &[u32] {
        &self.pids
    }
}

impl Drop for DescendantGuard {
    fn drop(&mut self) {
        for pid in &self.pids {
            force_kill(*pid);
        }
    }
}

fn wait_for_dead(pids: &[u32], timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if pids.iter().all(|pid| !pid_alive(*pid)) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(any(unix, windows))]
fn spawn_standing_descendants(world: &StandinWorld) -> (RpcConnection, DescendantGuard) {
    world.write_scenario(json!({
        "spawnDescendant": true,
        "descendantDelayMs": 0,
        "ignoreStdinClose": true,
    }));
    let connection = world.spawn(RpcLimits::default());
    recv_ready(&connection);
    let observation = world.wait_for_observation(|observation| {
        observation["descendantPids"]
            .as_array()
            .is_some_and(|pids| pids.len() >= 2)
    });
    let (_pids, guard) = descendant_guard_from_observation(&observation, 2);
    (connection, guard)
}

#[cfg(any(unix, windows))]
fn graceful_dispose_forced_tree_kill_case() {
    let world = StandinWorld::new();
    let (connection, guard) = spawn_standing_descendants(&world);
    let pids = guard.pids().to_vec();

    let timing = DisposeTiming {
        graceful_wait: Duration::from_millis(300),
        kill_wait: Duration::from_millis(500),
    };
    let started = Instant::now();
    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: true,
        timing,
    });
    let elapsed = started.elapsed();

    assert!(
        !outcome.exited_before_kill,
        "child ignoring stdin close should not report a graceful exit: {outcome:?}"
    );
    assert!(outcome.forced_kill, "expected forced process-tree kill");
    assert!(
        outcome.exited,
        "direct child exit must be confirmed: {outcome:?}"
    );
    assert!(
        !outcome.leftover_warning,
        "forced kill should confirm child exit: {outcome:?}"
    );
    assert!(
        elapsed >= timing.graceful_wait,
        "dispose returned before honoring graceful_wait {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(4),
        "forced dispose exceeded bounded time: {elapsed:?}"
    );

    let observation = world.wait_for_observation(|observation| {
        let lifecycle = &observation["lifecycle"];
        lifecycle["controlCommands"]
            .as_array()
            .is_some_and(|commands| commands.iter().any(|command| command["type"] == "abort"))
            && lifecycle["stdinClosed"].is_object()
    });
    let lifecycle = &observation["lifecycle"];
    let abort = lifecycle["controlCommands"]
        .as_array()
        .expect("controlCommands array")
        .iter()
        .find(|command| command["type"] == "abort")
        .expect("abort control command recorded");
    let stdin_closed = &lifecycle["stdinClosed"];
    assert!(
        abort["id"].is_number(),
        "abort command carries an id: {abort}"
    );
    let abort_seq = abort["seq"].as_u64().expect("abort seq");
    let stdin_closed_seq = stdin_closed["seq"].as_u64().expect("stdinClosed seq");
    let abort_at = abort["atMs"].as_u64().expect("abort atMs");
    let stdin_closed_at = stdin_closed["atMs"].as_u64().expect("stdinClosed atMs");
    assert!(
        abort_seq < stdin_closed_seq,
        "abort must be observed before stdin close: abort={abort} stdinClosed={stdin_closed}"
    );
    assert!(
        abort_at <= stdin_closed_at,
        "abort timestamp must not follow stdin close: {abort} vs {stdin_closed}"
    );
    assert!(
        lifecycle["exited"].is_null(),
        "force-killed stand-in should not report a clean exit: {lifecycle}"
    );

    assert!(
        wait_for_dead(&pids, Duration::from_secs(5)),
        "descendants survived forced tree kill: {pids:?}"
    );
    for pid in &pids {
        assert!(!pid_alive(*pid), "descendant {pid} should be dead");
    }
}

#[cfg(unix)]
#[test]
fn unix_graceful_dispose_forced_kill_tears_down_process_group_descendants() {
    graceful_dispose_forced_tree_kill_case();
}

#[cfg(windows)]
#[test]
fn windows_graceful_dispose_forced_kill_tears_down_job_object_descendants() {
    graceful_dispose_forced_tree_kill_case();
}

#[test]
fn prompt_stdin_close_exits_before_kill_without_waiting_graceful_window() {
    let world = StandinWorld::new();
    world.write_scenario(json!({"readStdin": true}));
    let connection = world.spawn(RpcLimits::default());
    recv_ready(&connection);

    let timing = DisposeTiming {
        graceful_wait: Duration::from_secs(2),
        kill_wait: Duration::from_secs(1),
    };
    let started = Instant::now();
    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: true,
        timing,
    });
    let elapsed = started.elapsed();

    assert_eq!(
        outcome,
        DisposeOutcome {
            exited_before_kill: true,
            forced_kill: false,
            exited: true,
            leftover_warning: false,
            status_code: Some(0),
        }
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "prompt stdin-close exit waited too long: {elapsed:?}"
    );
    assert!(
        elapsed < timing.graceful_wait,
        "prompt exit consumed the graceful window: {elapsed:?}"
    );

    let observation = world.wait_for_observation(|observation| {
        let lifecycle = &observation["lifecycle"];
        lifecycle["stdinClosed"].is_object() && lifecycle["exited"]["code"] == 0
    });
    let lifecycle = &observation["lifecycle"];
    let stdin_closed_seq = lifecycle["stdinClosed"]["seq"]
        .as_u64()
        .expect("stdinClosed seq");
    let exited_seq = lifecycle["exited"]["seq"].as_u64().expect("exited seq");
    assert!(
        stdin_closed_seq < exited_seq,
        "stand-in should exit after observing stdin close: {lifecycle}"
    );
}

#[cfg(any(unix, windows))]
#[test]
fn immediate_dispose_kills_descendants_fast_without_graceful_wait() {
    let world = StandinWorld::new();
    let (connection, guard) = spawn_standing_descendants(&world);
    let pids = guard.pids().to_vec();

    let started = Instant::now();
    connection.dispose();
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(2),
        "immediate dispose took too long: {elapsed:?}"
    );
    assert!(
        wait_for_dead(&pids, Duration::from_secs(5)),
        "descendants survived immediate dispose: {pids:?}"
    );
    for pid in &pids {
        assert!(!pid_alive(*pid), "descendant {pid} should be dead");
    }
}

#[cfg(any(unix, windows))]
#[test]
fn drop_kills_descendants_fast_without_graceful_wait() {
    let world = StandinWorld::new();
    let (connection, guard) = spawn_standing_descendants(&world);
    let pids = guard.pids().to_vec();

    let started = Instant::now();
    drop(connection);
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(2),
        "dropping connection took too long: {elapsed:?}"
    );
    assert!(
        wait_for_dead(&pids, Duration::from_secs(5)),
        "descendants survived connection drop: {pids:?}"
    );
    for pid in &pids {
        assert!(!pid_alive(*pid), "descendant {pid} should be dead");
    }
}

struct StubbornFakeChild {
    kills: Arc<AtomicUsize>,
}

impl RpcChildHandle for StubbornFakeChild {
    fn kill(&mut self) -> io::Result<()> {
        self.kills.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        Ok(None)
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        Err(io::Error::other("stubborn fake child did not exit"))
    }
}

#[test]
fn leftover_warning_is_reported_within_short_injected_timing() {
    let kills = Arc::new(AtomicUsize::new(0));
    let connection = RpcConnection::from_parts(
        io::sink(),
        io::empty(),
        StubbornFakeChild {
            kills: Arc::clone(&kills),
        },
        RpcLimits::default(),
    )
    .expect("build fake connection");

    let timing = DisposeTiming {
        graceful_wait: Duration::from_millis(80),
        kill_wait: Duration::from_millis(80),
    };
    let started = Instant::now();
    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: false,
        timing,
    });
    let elapsed = started.elapsed();

    assert_eq!(
        outcome,
        DisposeOutcome {
            exited_before_kill: false,
            forced_kill: true,
            exited: false,
            leftover_warning: true,
            status_code: None,
        }
    );
    assert!(
        elapsed >= timing.graceful_wait + timing.kill_wait,
        "dispose did not honor both bounded waits: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "leftover reporting was not bounded by injected timing: {elapsed:?}"
    );
    assert_eq!(kills.load(Ordering::SeqCst), 1);
    assert!(connection.is_disposed());
    drop(connection);
}
