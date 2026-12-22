//! Real-binary smoke tests for the startup OMP runtime probe state.
//!
//! Each test spawns the compiled `tessik-hub` binary against an isolated
//! temporary `TESSIK_HOME` with no OMP override and verifies the Hub keeps
//! serving while the typed runtime state is recorded in the sanitized log.

mod common;

#[cfg(unix)]
mod unix {
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use nix::sys::signal::Signal;
    use serde_json::{Value, json};
    use tempfile::TempDir;
    use tessik_agent::omp::{
        ProbeCacheEntry, load_pinned_manifest, probe_cache_path, write_probe_cache,
    };
    use tessik_contract::{MetaResponse, PROTOCOL_VERSION};

    use super::common::{log_file_entries, parse_structured_log_lines};

    const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
    const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
    const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
    const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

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

        /// Command with an explicit temp `TESSIK_HOME`, no Hub env overrides,
        /// no OMP override, and a temp `HOME`.
        fn command(&self) -> Command {
            let mut cmd = Command::new(BIN);
            for var in [
                "TESSIK_OMP_BIN",
                "TESSIK_HUB_NAME",
                "TESSIK_PORT",
                "TESSIK_DEV_ORIGIN",
                "TESSIK_HOME",
                "XDG_DATA_HOME",
                "LOCALAPPDATA",
            ] {
                cmd.env_remove(var);
            }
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
        fn pid(&self) -> u32 {
            self.child.as_ref().expect("hub process present").id()
        }

        fn stop(mut self, timeout: Duration) -> ProcessOutput {
            let status = wait_child(self.child.as_mut().expect("hub process present"), timeout);
            let _stdout = read_pipe(
                self.child
                    .as_mut()
                    .expect("hub process present")
                    .stdout
                    .take(),
            );
            let stderr = read_pipe(
                self.child
                    .as_mut()
                    .expect("hub process present")
                    .stderr
                    .take(),
            );
            self.child = None;
            ProcessOutput { status, stderr }
        }
    }

    impl Drop for HubGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    struct ProcessOutput {
        status: ExitStatus,
        stderr: Vec<u8>,
    }

    impl ProcessOutput {
        fn stderr_str(&self) -> String {
            String::from_utf8_lossy(&self.stderr).into_owned()
        }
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

    fn shutdown_process(guard: HubGuard) -> ProcessOutput {
        use nix::sys::signal::kill;
        use nix::unistd::Pid;

        kill(Pid::from_raw(guard.pid() as i32), Signal::SIGTERM)
            .expect("send SIGTERM to hub process");
        guard.stop(EXIT_TIMEOUT)
    }

    type Header = (String, String);

    struct HttpResponse {
        status: u16,
        body: Vec<u8>,
    }

    impl HttpResponse {
        fn body_text(&self) -> String {
            String::from_utf8_lossy(&self.body).into_owned()
        }

        fn json(&self) -> Value {
            serde_json::from_slice(&self.body)
                .unwrap_or_else(|err| panic!("response is not JSON: {err}: {}", self.body_text()))
        }
    }

    fn read_chunked<R: BufRead>(reader: &mut R) -> Vec<u8> {
        let mut body = Vec::new();
        loop {
            let mut line = String::new();
            let read = reader.read_line(&mut line).expect("read chunk size line");
            assert!(read > 0, "unexpected EOF reading chunk size");
            let size_text = line.trim().split(';').next().unwrap_or("");
            let size = usize::from_str_radix(size_text, 16)
                .unwrap_or_else(|err| panic!("invalid chunk size {line:?}: {err}"));
            if size == 0 {
                loop {
                    let mut trailer = String::new();
                    let read = reader.read_line(&mut trailer).expect("read chunk trailer");
                    if read == 0 || trailer == "\r\n" || trailer == "\n" {
                        break;
                    }
                }
                break;
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader
                .read_exact(&mut body[start..])
                .expect("read chunk body");
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf).expect("read chunk terminator");
        }
        body
    }

    fn http_get(port: u16, path: &str, headers: &[Header]) -> HttpResponse {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&addr, HTTP_TIMEOUT)
            .unwrap_or_else(|err| panic!("connect 127.0.0.1:{port}: {err}"));
        stream
            .set_read_timeout(Some(HTTP_TIMEOUT))
            .expect("set read timeout");
        stream
            .set_write_timeout(Some(HTTP_TIMEOUT))
            .expect("set write timeout");

        let mut request = format!("GET {path} HTTP/1.1\r\n");
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("Connection: close\r\n\r\n");
        stream
            .write_all(request.as_bytes())
            .unwrap_or_else(|err| panic!("write request: {err}"));
        stream.flush().expect("flush request");

        let mut reader = BufReader::new(stream);
        let mut head = Vec::new();
        loop {
            let mut line = Vec::new();
            let read = reader
                .read_until(b'\n', &mut line)
                .unwrap_or_else(|err| panic!("read response headers: {err}"));
            assert!(read > 0, "connection closed before response headers");
            head.extend_from_slice(&line);
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
            assert!(head.len() < 64 * 1024, "response headers too large");
        }

        let head_text = String::from_utf8(head).expect("response headers utf8");
        let mut lines = head_text.split("\r\n");
        let status_line = lines.next().expect("status line");
        let status: u16 = status_line
            .split(' ')
            .nth(1)
            .expect("status code")
            .parse()
            .unwrap_or_else(|err| panic!("invalid status line {status_line:?}: {err}"));

        let mut response_headers = Vec::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            let (name, value) = line
                .split_once(':')
                .unwrap_or_else(|| panic!("malformed response header {line:?}"));
            response_headers.push((name.trim().to_string(), value.trim().to_string()));
        }

        let chunked = response_headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("transfer-encoding")
                && value
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
        });
        let content_length = response_headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .map(|(_, value)| {
                value
                    .parse::<usize>()
                    .unwrap_or_else(|err| panic!("invalid content-length {value:?}: {err}"))
            });

        let body = if chunked {
            read_chunked(&mut reader)
        } else if let Some(length) = content_length {
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).expect("read response body");
            body
        } else {
            let mut body = Vec::new();
            reader.read_to_end(&mut body).expect("read response to EOF");
            body
        };

        HttpResponse { status, body }
    }

    fn host_header(info: &HubInfo) -> Header {
        ("Host".to_string(), format!("127.0.0.1:{}", info.port))
    }

    fn auth_header(info: &HubInfo) -> Header {
        (
            "Authorization".to_string(),
            format!("Bearer {}", info.token),
        )
    }

    fn assert_meta_ok(info: &HubInfo) {
        let response = http_get(info.port, "/api/meta", &[host_header(info)]);
        assert_eq!(
            response.status,
            200,
            "expected 200 from /api/meta, body: {}",
            response.body_text()
        );
        let value = response.json();
        assert_eq!(
            value,
            json!({
                "hubName": "Tessik",
                "protocolVersion": PROTOCOL_VERSION
            }),
            "unexpected /api/meta body: {}",
            response.body_text()
        );
        let parsed: MetaResponse =
            serde_json::from_slice(&response.body).expect("MetaResponse contract decode");
        assert_eq!(
            parsed,
            MetaResponse {
                hub_name: "Tessik".to_string(),
                protocol_version: PROTOCOL_VERSION.to_string(),
            }
        );
    }

    fn assert_snapshot_serves(info: &HubInfo) {
        let response = http_get(
            info.port,
            "/api/snapshot",
            &[host_header(info), auth_header(info)],
        );
        assert_eq!(
            response.status,
            200,
            "expected 200 from /api/snapshot, body: {}",
            response.body_text()
        );
        assert!(
            response.json().is_object(),
            "snapshot must be a JSON object"
        );
    }

    fn runtime_probe_events(home: &Path) -> Vec<Value> {
        let logs_dir = home.join("logs");
        let entries = log_file_entries(&logs_dir);
        assert!(!entries.is_empty(), "hub.log must exist");
        let mut events = Vec::new();
        for (name, path) in entries {
            let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {name}: {err}"));
            let context = format!("log file {name}");
            for value in parse_structured_log_lines(&text, &context) {
                if value.get("event").and_then(Value::as_str) == Some("omp_runtime_probe") {
                    events.push(value);
                }
            }
        }
        events
    }

    fn assert_logs_do_not_contain_paths_or_secrets(home: &Path, fake_home: &Path, token: &str) {
        let mut needles = vec![
            home.to_string_lossy().into_owned(),
            fake_home.to_string_lossy().into_owned(),
            token.to_string(),
        ];
        needles.retain(|needle| !needle.is_empty());
        for (name, path) in log_file_entries(&home.join("logs")) {
            let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {name}: {err}"));
            for needle in &needles {
                assert!(
                    !text.contains(needle),
                    "log file {name} leaked sensitive value {needle:?}: {text}"
                );
            }
            for value in parse_structured_log_lines(&text, &format!("log file {name}")) {
                if value.get("event").and_then(Value::as_str) == Some("omp_runtime_probe") {
                    for key in ["path", "error", "message", "secret", "token", "stderr"] {
                        assert!(
                            value.get(key).is_none(),
                            "runtime probe event leaked field {key}: {value}"
                        );
                    }
                }
            }
        }
    }

    fn mode_of(path: &Path) -> u32 {
        fs::symlink_metadata(path)
            .unwrap_or_else(|err| panic!("metadata {}: {err}", path.display()))
            .permissions()
            .mode()
            & 0o777
    }

    #[test]
    fn startup_runtime_unavailable_keeps_hub_serving_and_logs_sanitized_reason() {
        let _serial = serial();
        let sandbox = Sandbox::new();
        let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);

        assert!(
            sandbox.home.join("hub.json").is_file(),
            "hub.json must be written"
        );
        assert_meta_ok(&info);
        assert_snapshot_serves(&info);

        let events = runtime_probe_events(&sandbox.home);
        assert_eq!(
            events.len(),
            1,
            "expected one startup runtime probe event, got {events:?}"
        );
        let event = &events[0];
        let object = event.as_object().expect("runtime event object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["event", "level", "outcome", "reason", "timestamp"],
            "unexpected runtime event shape: {event}"
        );
        assert_eq!(event["event"], json!("omp_runtime_probe"));
        assert_eq!(event["level"], json!("warn"));
        assert_eq!(event["outcome"], json!("unavailable"));
        assert_eq!(event["reason"], json!("binary_resolution"));

        assert_logs_do_not_contain_paths_or_secrets(&sandbox.home, &sandbox.fake_home, &info.token);

        let output = shutdown_process(guard);
        assert!(
            output.status.success(),
            "hub did not shut down cleanly: {:?}\nstderr: {}",
            output.status,
            output.stderr_str()
        );
    }

    #[test]
    fn cached_probe_outcome_makes_runtime_available_without_an_omp_binary() {
        let _serial = serial();
        let sandbox = Sandbox::new();
        let loaded = load_pinned_manifest().expect("pinned manifest parses");
        let entry = ProbeCacheEntry {
            manifest_sha256: loaded.sha256.clone(),
            omp_version: loaded.manifest.version.clone(),
            capabilities: loaded.manifest.capabilities.clone(),
        };
        write_probe_cache(&sandbox.home, &entry).expect("seed owner-only probe cache");
        let cache_path = probe_cache_path(&sandbox.home, &loaded.sha256).expect("probe cache path");
        assert_eq!(mode_of(&cache_path), 0o600);

        let (guard, info) = spawn_hub(sandbox.command(), &sandbox.home);
        assert_meta_ok(&info);
        assert_snapshot_serves(&info);

        let events = runtime_probe_events(&sandbox.home);
        assert_eq!(
            events.len(),
            1,
            "expected one startup runtime probe event, got {events:?}"
        );
        let event = &events[0];
        let object = event.as_object().expect("runtime event object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "cached",
                "event",
                "level",
                "manifestSha256",
                "ompVersion",
                "outcome",
                "timestamp",
            ],
            "unexpected runtime event shape: {event}"
        );
        assert_eq!(event["event"], json!("omp_runtime_probe"));
        assert_eq!(event["level"], json!("info"));
        assert_eq!(event["outcome"], json!("available"));
        assert_eq!(event["cached"], json!(true));
        assert_eq!(event["manifestSha256"], json!(loaded.sha256));
        assert_eq!(event["ompVersion"], json!(loaded.manifest.version));

        assert_eq!(mode_of(&cache_path), 0o600);
        assert_eq!(mode_of(&sandbox.home.join("omp")), 0o700);
        let names: Vec<String> = fs::read_dir(sandbox.home.join("omp"))
            .expect("read omp dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(
            names.iter().all(|name| !name.starts_with("probe-tmp-")),
            "probe temp dirs left behind: {names:?}"
        );
        assert!(
            names.contains(&format!("probe-{}.json", loaded.sha256)),
            "cache file must remain: {names:?}"
        );

        assert_logs_do_not_contain_paths_or_secrets(&sandbox.home, &sandbox.fake_home, &info.token);

        let output = shutdown_process(guard);
        assert!(
            output.status.success(),
            "hub did not shut down cleanly: {:?}\nstderr: {}",
            output.status,
            output.stderr_str()
        );
    }
}
