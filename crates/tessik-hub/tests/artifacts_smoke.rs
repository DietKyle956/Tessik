//! Real-binary integration tests for Hub artifact garbage collection.
//!
//! Every test spawns the compiled `tessik-hub` binary against an isolated
//! temporary `TESSIK_HOME`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tempfile::TempDir;
use tessik_core::ARTIFACT_GC_GRACE_MS;
use tessik_hub::artifacts::ArtifactStore;
use tessik_store::{ArtifactLink, Store};

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const GC_PERIOD_ENV: &str = "TESSIK_TEST_ARTIFACT_GC_PERIOD_MS";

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

    /// Command with an explicit temp `TESSIK_HOME`, no Hub env overrides, and
    /// a temp `HOME` so a bug can never touch the real user home.
    fn command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        for var in [
            "TESSIK_HUB_NAME",
            "TESSIK_PORT",
            "TESSIK_DEV_ORIGIN",
            "TESSIK_TEST_WS_PING_INTERVAL_MS",
            GC_PERIOD_ENV,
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
    fn stop(mut self, timeout: Duration) -> ProcessOutput {
        let status = {
            let child = self.child.as_mut().expect("hub process already collected");
            wait_child(child, timeout)
        };
        let stdout = {
            let child = self.child.as_mut().expect("hub process present");
            read_pipe(child.stdout.take())
        };
        let stderr = {
            let child = self.child.as_mut().expect("hub process present");
            read_pipe(child.stderr.take())
        };
        self.child = None;
        ProcessOutput {
            status,
            stdout,
            stderr,
        }
    }
}

impl Drop for HubGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            terminate_child(&mut child);
        }
    }
}

struct ProcessOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl ProcessOutput {
    fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

#[cfg(unix)]
fn terminate_child(child: &mut Child) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    let pid = Pid::from_raw(child.id() as i32);
    let _ = kill(pid, Signal::SIGTERM);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(unix))]
fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
fn send_sigterm(guard: &HubGuard) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    let child = guard.child.as_ref().expect("hub process already collected");
    let pid = Pid::from_raw(child.id() as i32);
    kill(pid, Signal::SIGTERM).expect("send SIGTERM to hub process");
}

#[cfg(unix)]
fn stop_hub(guard: HubGuard) -> ProcessOutput {
    send_sigterm(&guard);
    guard.stop(EXIT_TIMEOUT)
}

#[cfg(not(unix))]
fn stop_hub(mut guard: HubGuard) -> ProcessOutput {
    if let Some(child) = guard.child.as_mut() {
        let _ = child.kill();
    }
    guard.stop(EXIT_TIMEOUT)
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
    let object = value
        .as_object()
        .ok_or_else(|| "hub.json is not a JSON object".to_string())?;
    if object.len() != 2 || !object.contains_key("baseUrl") || !object.contains_key("token") {
        return Err(format!(
            "hub.json must have exactly baseUrl and token, got keys {:?}",
            object.keys().collect::<Vec<_>>()
        ));
    }
    let base_url = object
        .get("baseUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| "hub.json baseUrl is not a string".to_string())?;
    let token = object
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
    if port == 0 {
        return Err("baseUrl must report the actual bound port, not 0".to_string());
    }
    Ok(HubInfo { token, port })
}

fn wait_for_hub_info(child: &mut Child, home: &Path, previous: Option<&[u8]>) -> HubInfo {
    let path = home.join("hub.json");
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        let last_problem = match fs::read(&path) {
            Ok(bytes) => {
                if previous == Some(bytes.as_slice()) {
                    Some(String::from("hub.json still has previous start's contents"))
                } else {
                    match parse_hub_info(&bytes) {
                        Ok(info) => return info,
                        Err(problem) => Some(problem),
                    }
                }
            }
            Err(err) => Some(format!("reading {}: {err}", path.display())),
        };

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
            let problem = last_problem
                .as_deref()
                .unwrap_or("hub.json not created yet");
            panic!("timed out waiting for hub.json ({problem})");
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

fn meta_status(port: u16) -> u16 {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, HTTP_TIMEOUT).expect("connect hub");
    stream
        .set_read_timeout(Some(HTTP_TIMEOUT))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(HTTP_TIMEOUT))
        .expect("set write timeout");
    let request =
        format!("GET /api/meta HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .expect("write meta request");
    stream.flush().expect("flush meta request");
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader
        .read_line(&mut status_line)
        .expect("read status line");
    status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("invalid status line {status_line:?}"))
}

fn now_ms() -> i64 {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch");
    i64::try_from(duration.as_millis()).expect("epoch ms fits i64")
}

fn set_file_mtime_ms(path: &Path, mtime_ms: i64) {
    let time = UNIX_EPOCH + Duration::from_millis(mtime_ms as u64);
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open file for mtime");
    file.set_modified(time).expect("set file mtime");
}

fn write_cas_blob(home: &Path, sha256: &str, bytes: &[u8], mtime_ms: i64) -> PathBuf {
    let path = home.join("artifacts").join(&sha256[..2]).join(sha256);
    fs::create_dir_all(path.parent().expect("blob parent")).expect("create prefix dir");
    fs::write(&path, bytes).expect("write cas blob");
    set_file_mtime_ms(&path, mtime_ms);
    path
}

#[test]
fn startup_gc_removes_orphans_and_old_unreferenced_artifacts() {
    const OLD_UNLINKED: &[u8] = b"smoke old unlinked artifact\n";
    const OLD_LINKED: &[u8] = b"smoke old linked artifact\n";
    const RECENT_UNLINKED: &[u8] = b"smoke recent unlinked artifact\n";

    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    fs::create_dir_all(home).expect("create home");
    let store = Store::open(&home.join("hub.db")).expect("open seed store");
    let artifacts = ArtifactStore::new(home.clone(), store.clone());
    let now = now_ms();
    let old_created = now - ARTIFACT_GC_GRACE_MS - 3_600_000;
    let recent_created = now - 60_000;

    let old_unlinked = artifacts
        .put(OLD_UNLINKED, "text/plain", "old.txt", old_created)
        .expect("seed old unlinked");
    let old_linked = artifacts
        .put(OLD_LINKED, "text/plain", "linked.txt", old_created)
        .expect("seed old linked");
    store
        .link_artifact(ArtifactLink {
            artifact_id: old_linked.id.clone(),
            owner_type: "task".to_string(),
            owner_id: "t1".to_string(),
            role: "evidence".to_string(),
        })
        .expect("link old artifact");
    let recent = artifacts
        .put(RECENT_UNLINKED, "text/plain", "recent.txt", recent_created)
        .expect("seed recent");

    let artifacts_dir = home.join("artifacts");
    let root_temp = artifacts_dir.join(".artifact.tmp-startup-root");
    fs::write(&root_temp, b"temp").expect("write root temp");
    let prefix_temp = artifacts_dir
        .join(&old_unlinked.sha256[..2])
        .join(".artifact.tmp-startup-prefix");
    fs::write(&prefix_temp, b"temp").expect("write prefix temp");

    let stale_orphan_sha = format!("ab{}", "c".repeat(62));
    let stale_orphan_path = write_cas_blob(
        home,
        &stale_orphan_sha,
        b"stale metadata-less",
        now - ARTIFACT_GC_GRACE_MS - 60_000,
    );
    let grace_orphan_sha = format!("cd{}", "e".repeat(62));
    let grace_orphan_path = write_cas_blob(
        home,
        &grace_orphan_sha,
        b"recent metadata-less",
        now - 60_000,
    );

    store.close_clean().expect("close seed store");

    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_eq!(meta_status(info.port), 200);

    assert!(!root_temp.exists());
    assert!(!prefix_temp.exists());
    assert!(!artifacts.blob_path(&old_unlinked.sha256).exists());
    assert!(artifacts.blob_path(&old_linked.sha256).exists());
    assert!(artifacts.blob_path(&recent.sha256).exists());
    assert!(!stale_orphan_path.exists());
    assert!(grace_orphan_path.exists());

    let output = stop_hub(guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "graceful shutdown must exit 0\nstderr: {}",
        output.stderr_str()
    );
    assert!(
        !output.stdout_str().contains(&info.token) && !output.stderr_str().contains(&info.token),
        "shutdown output must not leak the bootstrap token"
    );

    let store = Store::open(&home.join("hub.db")).expect("reopen store");
    assert!(
        store
            .artifact_by_id(&old_unlinked.id)
            .expect("read old unlinked metadata")
            .is_none()
    );
    assert_eq!(
        store
            .artifact_by_id(&old_linked.id)
            .expect("read linked metadata"),
        Some(old_linked)
    );
    assert_eq!(
        store
            .artifact_by_id(&recent.id)
            .expect("read recent metadata"),
        Some(recent)
    );
    assert!(
        store
            .artifact_by_sha256(&stale_orphan_sha)
            .expect("read stale orphan metadata")
            .is_none()
    );
    store.close_clean().expect("close reopened store");
}

#[test]
fn periodic_gc_removes_backdated_metadata_less_blobs_while_hub_serves() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    let mut cmd = sandbox.command();
    cmd.env(GC_PERIOD_ENV, "50");
    let (guard, info) = spawn_hub(cmd, home);
    assert_eq!(meta_status(info.port), 200);

    let now = now_ms();
    let old_sha = format!("ef{}", "0".repeat(62));
    let old_path = write_cas_blob(
        home,
        &old_sha,
        b"periodic stale metadata-less",
        now - ARTIFACT_GC_GRACE_MS - 3_600_000,
    );
    let recent_sha = format!("12{}", "3".repeat(62));
    let recent_path = write_cas_blob(
        home,
        &recent_sha,
        b"periodic recent metadata-less",
        now - 60_000,
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while old_path.exists() {
        assert!(
            Instant::now() < deadline,
            "periodic GC did not remove the backdated metadata-less blob within 5s"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    assert!(
        recent_path.exists(),
        "metadata-less blob within grace must be retained"
    );
    assert_eq!(
        meta_status(info.port),
        200,
        "hub must remain healthy while periodic GC runs"
    );

    let output = stop_hub(guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "graceful shutdown must exit 0\nstderr: {}",
        output.stderr_str()
    );
    assert!(
        !output.stdout_str().contains(&info.token) && !output.stderr_str().contains(&info.token),
        "shutdown output must not leak the bootstrap token"
    );
}
