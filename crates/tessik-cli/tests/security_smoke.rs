//! Real-process external security tests for `tessik-cli status` against a real
//! `tessik-hub` process and an isolated temporary `TESSIK_HOME`.

use std::fs;
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const LOG_TIMEOUT: Duration = Duration::from_secs(10);

const CLI_BIN: &str = env!("CARGO_BIN_EXE_tessik-cli");
const OWNED_DIRS: &[&str] = &[
    "sessions/",
    "omp/",
    "omp/sessions/",
    "artifacts/",
    "logs/",
    "keys/",
    "repos/",
    "workspaces/",
];

/// Serializes real-process tests within this test binary.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

fn hub_binary() -> PathBuf {
    let exe = std::env::current_exe().expect("current test executable path");
    let name = format!("tessik-hub{}", std::env::consts::EXE_SUFFIX);
    let mut dir = exe.parent();
    while let Some(current) = dir {
        let candidate = current.join(&name);
        if candidate.is_file() {
            return candidate;
        }
        dir = current.parent();
    }
    panic!(
        "missing tessik-hub binary {name} next to test profile; build it first with `cargo build -p tessik-hub`"
    );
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

    fn cli(&self) -> Command {
        let mut cmd = Command::new(CLI_BIN);
        for var in ["XDG_DATA_HOME", "LOCALAPPDATA", "TESSIK_HOME"] {
            cmd.env_remove(var);
        }
        cmd.env("TESSIK_HOME", &self.home);
        cmd.env("HOME", &self.fake_home);
        cmd
    }

    fn run_status(&self) -> Output {
        self.cli()
            .arg("status")
            .output()
            .expect("run tessik-cli status")
    }
}

struct HubProcess {
    child: Option<Child>,
}

impl Drop for HubProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct RealHub {
    _process: HubProcess,
    port: u16,
    token: String,
    base_url: String,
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

fn run_to_exit(mut cmd: Command, timeout: Duration) -> ProcessOutput {
    let mut child = cmd.spawn().expect("spawn tessik-hub");
    let status = wait_child(&mut child, timeout);
    let stdout = read_pipe(child.stdout.take());
    let stderr = read_pipe(child.stderr.take());
    ProcessOutput {
        status,
        stdout,
        stderr,
    }
}

fn parse_hub_json(bytes: &[u8]) -> Option<(u16, String, String)> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let object = value.as_object()?;
    if object.len() != 2 {
        return None;
    }
    let base_url = object.get("baseUrl")?.as_str()?.to_string();
    let token = object.get("token")?.as_str()?.to_string();
    let port_text = base_url.strip_prefix("http://127.0.0.1:")?;
    let port: u16 = port_text.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some((port, token, base_url))
}

fn spawn_hub(sandbox: &Sandbox) -> RealHub {
    let mut cmd = Command::new(hub_binary());
    for var in [
        "TESSIK_HUB_NAME",
        "TESSIK_PORT",
        "TESSIK_DEV_ORIGIN",
        "XDG_DATA_HOME",
        "LOCALAPPDATA",
        "TESSIK_HOME",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("TESSIK_HOME", &sandbox.home);
    cmd.env("HOME", &sandbox.fake_home);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = cmd.spawn().expect("spawn tessik-hub");
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let hub_json_path = sandbox.home.join("hub.json");
    let (port, token, base_url) = loop {
        if let Ok(bytes) = fs::read(&hub_json_path)
            && let Some(parsed) = parse_hub_json(&bytes)
        {
            break parsed;
        }
        if let Some(status) = child.try_wait().expect("poll hub process") {
            let stderr = read_pipe(child.stderr.take());
            let stdout = read_pipe(child.stdout.take());
            panic!(
                "hub exited before writing usable hub.json: {status}\nstderr: {}\nstdout: {}",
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
    };

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let serve_deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            break;
        }
        if let Some(status) = child.try_wait().expect("poll hub process") {
            let stderr = read_pipe(child.stderr.take());
            let stdout = read_pipe(child.stdout.take());
            panic!(
                "hub exited before serving on port {port}: {status}\nstderr: {}\nstdout: {}",
                String::from_utf8_lossy(&stderr),
                String::from_utf8_lossy(&stdout)
            );
        }
        if Instant::now() >= serve_deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("timed out waiting for hub to listen on port {port}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    RealHub {
        _process: HubProcess { child: Some(child) },
        port,
        token,
        base_url,
    }
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack.len() >= needle.len()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn wait_until(timeout: Duration, what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {what}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::Permissions::from_mode(mode);
        fs::set_permissions(path, permissions)
            .unwrap_or_else(|err| panic!("chmod {}: {err}", path.display()));
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}

fn assert_file_mode(path: &Path, expected: u32, context: &str) {
    let meta = fs::symlink_metadata(path)
        .unwrap_or_else(|err| panic!("{context}: metadata {}: {err}", path.display()));
    assert!(
        !meta.file_type().is_symlink() && meta.is_file(),
        "{context}: {} must be a regular file",
        path.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let actual = meta.permissions().mode() & 0o777;
        assert_eq!(
            actual,
            expected,
            "{context}: {} must have mode {expected:o}, got {actual:o}",
            path.display()
        );
    }
    #[cfg(not(unix))]
    {
        let _ = expected;
    }
}

fn assert_dir_mode(path: &Path, expected: u32, context: &str) {
    let meta = fs::symlink_metadata(path)
        .unwrap_or_else(|err| panic!("{context}: metadata {}: {err}", path.display()));
    assert!(
        !meta.file_type().is_symlink() && meta.is_dir(),
        "{context}: {} must be a directory",
        path.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let actual = meta.permissions().mode() & 0o777;
        assert_eq!(
            actual,
            expected,
            "{context}: {} must have mode {expected:o}, got {actual:o}",
            path.display()
        );
    }
    #[cfg(not(unix))]
    {
        let _ = expected;
    }
}

fn relative_display(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn collect_entries(root: &Path) -> Vec<String> {
    let mut entries = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let read_dir = match fs::read_dir(&dir) {
            Ok(read_dir) => read_dir,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => panic!("list {}: {err}", dir.display()),
        };
        for entry in read_dir {
            let entry =
                entry.unwrap_or_else(|err| panic!("read entry in {}: {err}", dir.display()));
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .unwrap_or_else(|err| panic!("metadata {}: {err}", path.display()));
            let mut rel = relative_display(root, &path);
            if meta.file_type().is_symlink() {
                rel.push_str("@symlink");
                entries.push(rel);
            } else if meta.is_dir() {
                rel.push('/');
                entries.push(rel);
                stack.push(path);
            } else {
                entries.push(rel);
            }
        }
    }
    entries.sort();
    entries
}

fn walk_regular_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let read_dir = match fs::read_dir(&dir) {
            Ok(read_dir) => read_dir,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => panic!("list {}: {err}", dir.display()),
        };
        for entry in read_dir {
            let entry =
                entry.unwrap_or_else(|err| panic!("read entry in {}: {err}", dir.display()));
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .unwrap_or_else(|err| panic!("metadata {}: {err}", path.display()));
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                files.push(path);
            }
        }
    }
    files
}

#[test]
fn cli_status_with_real_hub_succeeds_without_leaking_token_or_secret_fallbacks() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let hub = spawn_hub(&sandbox);
    let home = &sandbox.home;
    let token = hub.token.clone();

    assert_eq!(
        hub.base_url,
        format!("http://127.0.0.1:{}", hub.port),
        "hub.json baseUrl must be the exact loopback URL"
    );
    assert!(
        !hub.base_url.contains(&token),
        "baseUrl must never contain the bootstrapping token"
    );
    assert_file_mode(&home.join("hub.json"), 0o600, "hub.json");
    assert_dir_mode(&home.join("repos"), 0o700, "repos/");
    assert_dir_mode(&home.join("workspaces"), 0o700, "workspaces/");

    let hub_json: Value =
        serde_json::from_slice(&fs::read(home.join("hub.json")).expect("read hub.json"))
            .expect("parse hub.json");
    assert_eq!(hub_json["baseUrl"], hub.base_url);
    assert_eq!(hub_json["token"], token);

    let output = sandbox.run_status();
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(
        output.status.code(),
        Some(0),
        "tessik-cli status must succeed\nstderr: {stderr}\nstdout: {stdout}"
    );
    assert!(stderr.is_empty(), "expected empty stderr, got: {stderr}");
    assert!(
        stdout.starts_with("reachable: true\n"),
        "unexpected status output: {stdout}"
    );
    for key in ["hubName: ", "protocolVersion: ", "recordId: ", "cursor: "] {
        assert!(
            stdout.contains(key),
            "status output missing {key:?}: {stdout}"
        );
    }
    assert!(
        !stdout.contains(&token),
        "CLI stdout leaked bootstrap token: {stdout}"
    );
    assert!(
        !stderr.contains(&token),
        "CLI stderr leaked bootstrap token: {stderr}"
    );
    assert!(
        !stdout.contains("http://127.0.0.1"),
        "CLI status output must not print Hub URLs: {stdout}"
    );

    wait_until(LOG_TIMEOUT, "hub.log exists and is non-empty", || {
        fs::metadata(home.join("logs").join("hub.log"))
            .map(|meta| meta.len() > 0)
            .unwrap_or(false)
    });

    let entries = collect_entries(home);
    let allowed_files = [
        "hub.json",
        "hub.db",
        "hub.db-wal",
        "hub.db-shm",
        "config.toml",
        "hub.lock",
        "logs/hub.log",
    ];
    for entry in &entries {
        if entry.ends_with('/') {
            assert!(
                OWNED_DIRS.contains(&entry.as_str()),
                "unexpected directory in Hub home layout: {entry}"
            );
        } else {
            assert!(
                allowed_files.contains(&entry.as_str()),
                "unexpected file in Hub home layout: {entry}"
            );
        }
    }
    for required in OWNED_DIRS {
        assert!(
            entries.iter().any(|entry| entry == required),
            "missing expected owned directory: {required}"
        );
    }
    for required in [
        "hub.json",
        "hub.db",
        "config.toml",
        "hub.lock",
        "logs/hub.log",
    ] {
        assert!(
            entries.iter().any(|entry| entry == required),
            "missing expected Hub file: {required}"
        );
    }

    let secret_area_files: Vec<&String> = entries
        .iter()
        .filter(|entry| {
            !entry.ends_with('/')
                && (entry.starts_with("keys/")
                    || entry.starts_with("sessions/")
                    || entry.starts_with("omp/"))
        })
        .collect();
    assert!(
        secret_area_files.is_empty(),
        "keys/, sessions/, and omp/ must contain no plaintext secret or session files: {secret_area_files:?}"
    );

    let token_bytes = token.as_bytes();
    for path in walk_regular_files(home) {
        let rel = relative_display(home, &path);
        let bytes = fs::read(&path).unwrap_or_else(|err| panic!("read {rel}: {err}"));
        if rel == "hub.json" {
            assert!(
                contains_bytes(&bytes, token_bytes),
                "hub.json must be the intentional token file"
            );
        } else {
            assert!(
                !contains_bytes(&bytes, token_bytes),
                "file {rel} must not contain the bootstrap token"
            );
        }
    }

    let config_text = fs::read_to_string(home.join("config.toml")).expect("read config.toml");
    assert!(
        !config_text.contains(&token),
        "config.toml must never contain the bootstrap token"
    );
    assert!(
        !config_text.contains("api_key") && !config_text.contains("token"),
        "config.toml must not contain secret fields: {config_text}"
    );

    drop(hub);
}

#[test]
fn config_rejects_secret_fields_without_leaking_or_creating_plaintext_fallbacks() {
    let _serial = serial();
    let pid = std::process::id();
    let cases = [
        (
            "api_key",
            format!("hub_name = \"Tessik\"\napi_key = \"CLI_SECRET_KEY_{pid}\"\n"),
        ),
        (
            "token",
            format!("hub_name = \"Tessik\"\ntoken = \"CLI_SECRET_TOKEN_{pid}\"\n"),
        ),
        (
            "nested",
            format!("hub_name = \"Tessik\"\n[secrets]\ntoken = \"CLI_SECRET_NESTED_{pid}\"\n"),
        ),
    ];

    for (field, config_contents) in cases {
        let marker = format!("CLI_SECRET_MARKER_{field}_{pid}");
        let config_contents = config_contents.replace(
            &match field {
                "api_key" => format!("CLI_SECRET_KEY_{pid}"),
                "token" => format!("CLI_SECRET_TOKEN_{pid}"),
                "nested" => format!("CLI_SECRET_NESTED_{pid}"),
                _ => unreachable!(),
            },
            &marker,
        );
        let sandbox = Sandbox::new();
        let home = &sandbox.home;
        fs::create_dir_all(home).expect("create home");
        let config_path = home.join("config.toml");
        fs::write(&config_path, &config_contents).expect("write config.toml");
        set_mode(&config_path, 0o644);

        let mut cmd = Command::new(hub_binary());
        for var in [
            "TESSIK_HUB_NAME",
            "TESSIK_PORT",
            "TESSIK_DEV_ORIGIN",
            "XDG_DATA_HOME",
            "LOCALAPPDATA",
            "TESSIK_HOME",
        ] {
            cmd.env_remove(var);
        }
        cmd.env("TESSIK_HOME", home);
        cmd.env("HOME", &sandbox.fake_home);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let output = run_to_exit(cmd, STARTUP_TIMEOUT);
        let stdout = output.stdout_str();
        let stderr = output.stderr_str();
        assert!(
            !output.status.success(),
            "config with secret field {field} must be refused\nstdout: {stdout}\nstderr: {stderr}"
        );
        assert!(
            !stdout.contains(&marker),
            "hub stdout leaked secret marker for {field}: {stdout}"
        );
        assert!(
            !stderr.contains(&marker),
            "hub stderr leaked secret marker for {field}: {stderr}"
        );
        assert!(
            !home.join("hub.json").exists(),
            "refused config must not write hub.json"
        );
        assert!(
            !home.join("hub.db").exists(),
            "refused config must not create state database"
        );

        let entries = collect_entries(home);
        let allowed_files = ["config.toml", "hub.lock", "logs/hub.log"];
        for entry in &entries {
            if entry.ends_with('/') {
                assert!(
                    OWNED_DIRS.contains(&entry.as_str()),
                    "unexpected directory after config refusal: {entry}"
                );
            } else {
                assert!(
                    allowed_files.contains(&entry.as_str()),
                    "unexpected file after config refusal (possible plaintext fallback): {entry}"
                );
            }
        }
        let secret_area_files: Vec<&String> = entries
            .iter()
            .filter(|entry| {
                !entry.ends_with('/')
                    && (entry.starts_with("keys/")
                        || entry.starts_with("sessions/")
                        || entry.starts_with("omp/"))
            })
            .collect();
        assert!(
            secret_area_files.is_empty(),
            "keys/, sessions/, and omp/ must remain empty of secret files: {secret_area_files:?}"
        );

        let marker_bytes = marker.as_bytes();
        for path in walk_regular_files(home) {
            let rel = relative_display(home, &path);
            let bytes = fs::read(&path).unwrap_or_else(|err| panic!("read {rel}: {err}"));
            if contains_bytes(&bytes, marker_bytes) {
                assert_eq!(
                    rel, "config.toml",
                    "secret marker must exist only in the rejected config file, found in {rel}"
                );
            }
            assert!(
                !rel.starts_with("keys/")
                    && !rel.starts_with("sessions/")
                    && !rel.starts_with("omp/"),
                "no fallback secret/session file may exist: {rel}"
            );
        }

        let status = sandbox.run_status();
        let status_stdout = stdout_of(&status);
        let status_stderr = stderr_of(&status);
        assert!(
            !status.status.success(),
            "status without a running Hub must fail"
        );
        assert!(
            !status_stdout.contains(&marker) && !status_stderr.contains(&marker),
            "CLI output leaked config secret marker: stdout={status_stdout} stderr={status_stderr}"
        );
    }
}
