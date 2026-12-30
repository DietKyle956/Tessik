//! Real-binary smoke tests for Hub startup recovery and schema safety.
//!
//! Every test spawns the compiled `tessik-hub` binary against an isolated
//! temporary `TESSIK_HOME` and talks to it over raw loopback TCP or inspects
//! the durable database through public store/process/file boundaries.

use std::fs;
use std::io::Read;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[cfg(unix)]
use nix::sys::signal::Signal;
#[cfg(unix)]
use serde_json::{Value, json};
use tempfile::TempDir;
#[cfg(unix)]
use tessik_contract::PROTOCOL_VERSION;
use tessik_contract::{
    ActorKind, EVENT_HUB_NAME_SET, EVENT_PROJECT_CREATED, EventActor, EventPayload, EventRefs,
    HubNameSet,
};
use tessik_store::{NewEvent, SUPPORTED_SCHEMA_VERSION, Store};

const BIN: &str = env!("CARGO_BIN_EXE_tessik-hub");
#[cfg(unix)]
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(unix)]
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

const SQLITE_PAGE_SIZE: usize = 4096;

#[cfg(unix)]
const COMMAND_ID_RECOVER: &str = "0190d8f0-0000-7000-8000-00000000000b";
#[cfg(unix)]
const COMMAND_ID_CRASH: &str = "0190d8f0-0000-7000-8000-00000000000c";
#[cfg(unix)]
const COMMAND_RECOVER_BODY: &str = r#"{"commandId":"0190d8f0-0000-7000-8000-00000000000b","command":{"type":"set_hub_name","content":{"hubName":"Recovered"}}}"#;
#[cfg(unix)]
const COMMAND_CRASH_BODY: &str = r#"{"commandId":"0190d8f0-0000-7000-8000-00000000000c","command":{"type":"set_hub_name","content":{"hubName":"CrashSafe"}}}"#;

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
            "TESSIK_TEST_KEYCHAIN_UNAVAILABLE",
            "XDG_DATA_HOME",
            "LOCALAPPDATA",
        ] {
            cmd.env_remove(var);
        }
        cmd.env_remove("TESSIK_HOME");
        cmd.env("TESSIK_HOME", &self.home);
        cmd.env("HOME", &self.fake_home);
        cmd.env("TESSIK_TEST_KEYCHAIN_UNAVAILABLE", "1");
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd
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

fn run_to_exit(mut cmd: Command, timeout: Duration) -> ProcessOutput {
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|err| panic!("spawn {BIN}: {err}"));
    let status = wait_child(&mut child, timeout);
    let stdout = read_pipe(child.stdout.take());
    let stderr = read_pipe(child.stderr.take());
    ProcessOutput {
        status,
        stdout,
        stderr,
    }
}

fn assert_startup_refusal(cmd: Command, home: &Path, expected_code: &str) -> ProcessOutput {
    let output = run_to_exit(cmd, EXIT_TIMEOUT);
    let stderr = output.stderr_str();
    let stdout = output.stdout_str();
    assert_eq!(
        output.status.code(),
        Some(1),
        "startup refusal must exit nonzero (1)\nstderr: {stderr}\nstdout: {stdout}"
    );
    assert!(
        stderr.contains(expected_code),
        "stderr must contain typed code `{expected_code}`\nstderr: {stderr}\nstdout: {stdout}"
    );
    assert!(
        !home.join("hub.json").exists(),
        "hub.json must not be written for a refused startup\nstderr: {stderr}"
    );
    let home_text = home.display().to_string();
    assert!(
        !stderr.contains(&home_text) && !stdout.contains(&home_text),
        "startup refusal must not leak paths\nstderr: {stderr}\nstdout: {stdout}"
    );
    let lowered = format!("{stderr}\n{stdout}").to_ascii_lowercase();
    for forbidden in ["sqlite", "pragma", "create table", "integrity_check"] {
        assert!(
            !lowered.contains(forbidden),
            "startup refusal leaked internal detail `{forbidden}`\nstderr: {stderr}\nstdout: {stdout}"
        );
    }
    output
}

/// Seeds a healthy established database, then leaves its clean marker clear by
/// dropping the store without a clean close, and finally corrupts the page
/// header of the last allocated page while keeping the database header valid.
fn seed_corrupt_db(home: &Path) {
    fs::create_dir_all(home).expect("create home");
    let db_path = home.join("hub.db");
    {
        let store = Store::open(&db_path).expect("open store for corrupt seed");
        for index in 0..128u64 {
            let event = NewEvent {
                event_type: EVENT_HUB_NAME_SET.to_string(),
                actor: EventActor {
                    kind: ActorKind::Host,
                },
                created_at_ms: 1_797_439_820_000 + i64::try_from(index).expect("index fits i64"),
                refs: EventRefs::default(),
                payload: EventPayload::from_hub_name_set(&HubNameSet {
                    hub_name: format!("Seed-{index:03}"),
                }),
            };
            store.append_event(event).expect("append seed event");
        }
    }
    assert!(
        !home.join("hub.db-wal").exists(),
        "closing the seed store must checkpoint and remove the WAL"
    );

    let mut bytes = fs::read(&db_path).expect("read seeded db");
    assert!(bytes.len() >= 100, "seeded db is too small");
    // The seed closes cleanly at the SQLite layer but drops without setting
    // the Hub clean-shutdown marker. Force rollback-journal header flags so a
    // read-only integrity check cannot create WAL sidecars.
    bytes[18] = 1;
    bytes[19] = 1;
    let page_size = match u16::from_be_bytes([bytes[16], bytes[17]]) {
        1 => 65_536usize,
        size => usize::from(size),
    };
    assert!(
        page_size >= 512 && bytes.len().is_multiple_of(page_size),
        "seeded db has an invalid page layout"
    );
    let pages = bytes.len() / page_size;
    assert!(pages >= 4, "seeded db must span several pages, got {pages}");
    let last_page_start = (pages - 1) * page_size;
    let page_type = bytes[last_page_start];
    assert!(
        matches!(page_type, 0x02 | 0x05 | 0x0A | 0x0D),
        "unexpected last page type {page_type:#x}"
    );
    bytes[last_page_start] = 0xFF;
    fs::write(&db_path, bytes).expect("write corrupt db");
}

/// Seeds an established, valid database whose `user_version` is newer than
/// this binary supports.
fn seed_newer_schema_db(home: &Path) {
    fs::create_dir_all(home).expect("create home");
    let db_path = home.join("hub.db");
    let store = Store::open(&db_path).expect("open store for schema seed");
    store.close_clean().expect("close schema seed cleanly");

    let newer = SUPPORTED_SCHEMA_VERSION + 1;
    let mut bytes = fs::read(&db_path).expect("read seeded db");
    assert!(bytes.len() >= 100, "seeded db is too small");
    // Use rollback journaling so the version preflight cannot need sidecars.
    bytes[18] = 1;
    bytes[19] = 1;
    bytes[60..64].copy_from_slice(&newer.to_be_bytes());
    fs::write(&db_path, bytes).expect("write newer-schema db");
}

/// Seeds a version-0 database that already owns a `settings` table. The
/// baseline migration creates `meta`, `events`, indexes, and
/// `command_receipts` before failing on `CREATE TABLE settings`.
fn seed_migration_conflict_db(home: &Path) {
    fs::create_dir_all(home).expect("create home");
    write_single_table_sqlite(
        &home.join("hub.db"),
        "settings",
        "CREATE TABLE settings (seed TEXT)",
    );
}

fn write_single_table_sqlite(path: &Path, table_name: &str, sql: &str) {
    let master_page = sqlite_master_page(table_name, sql);
    let mut root_page = vec![0u8; SQLITE_PAGE_SIZE];
    root_page[0] = 0x0D; // leaf table b-tree page
    write_be_u16(&mut root_page, 5, SQLITE_PAGE_SIZE as u16);

    let mut bytes = Vec::with_capacity(SQLITE_PAGE_SIZE * 2);
    bytes.extend_from_slice(&master_page);
    bytes.extend_from_slice(&root_page);
    fs::write(path, bytes).expect("write handcrafted sqlite db");
}

fn sqlite_master_page(table_name: &str, sql: &str) -> Vec<u8> {
    let mut serials = Vec::new();
    put_varint(&mut serials, 13 + 2 * 5); // "table"
    put_varint(&mut serials, 13 + 2 * table_name.len() as u64);
    put_varint(&mut serials, 13 + 2 * table_name.len() as u64);
    put_varint(&mut serials, 1); // rootpage stored as one-byte integer
    put_varint(&mut serials, 13 + 2 * sql.len() as u64);

    let mut header_size = serials.len() + 1;
    let header_prefix = loop {
        let mut trial = Vec::new();
        put_varint(&mut trial, header_size as u64);
        let next_size = serials.len() + trial.len();
        if next_size == header_size {
            break trial;
        }
        header_size = next_size;
    };
    let mut record = Vec::new();
    record.extend_from_slice(&header_prefix);
    record.extend_from_slice(&serials);
    record.extend_from_slice(b"table");
    record.extend_from_slice(table_name.as_bytes());
    record.extend_from_slice(table_name.as_bytes());
    record.push(2); // rootpage 2
    record.extend_from_slice(sql.as_bytes());

    let mut cell = Vec::new();
    put_varint(&mut cell, record.len() as u64);
    put_varint(&mut cell, 1); // sqlite_master rowid
    cell.extend_from_slice(&record);

    let mut page = vec![0u8; SQLITE_PAGE_SIZE];
    page[0..16].copy_from_slice(b"SQLite format 3\0");
    write_be_u16(&mut page, 16, SQLITE_PAGE_SIZE as u16);
    page[18] = 1; // legacy write version
    page[19] = 1; // legacy read version
    page[20] = 0; // reserved space
    page[21] = 64;
    page[22] = 32;
    page[23] = 32;
    write_be_u32(&mut page, 24, 1); // change counter
    write_be_u32(&mut page, 28, 2); // database size in pages
    write_be_u32(&mut page, 40, 1); // schema cookie
    write_be_u32(&mut page, 44, 4); // schema format
    write_be_u32(&mut page, 56, 1); // UTF-8 text encoding
    // user_version at offset 60 remains 0.
    write_be_u32(&mut page, 92, 1); // version-valid-for
    write_be_u32(&mut page, 96, 3_045_000); // sqlite version number

    let cell_offset = SQLITE_PAGE_SIZE - cell.len();
    assert!(
        cell_offset >= 100 + 8 + 2,
        "sqlite_master cell does not fit on page 1"
    );
    let btree = 100usize;
    page[btree] = 0x0D; // leaf table b-tree page
    write_be_u16(&mut page, btree + 3, 1); // one cell
    write_be_u16(&mut page, btree + 5, cell_offset as u16);
    page[btree + 7] = 0; // fragmented free bytes
    write_be_u16(&mut page, btree + 8, cell_offset as u16);
    page[cell_offset..cell_offset + cell.len()].copy_from_slice(&cell);
    page
}

fn put_varint(out: &mut Vec<u8>, value: u64) {
    if value < 0x80 {
        out.push(value as u8);
        return;
    }
    let mut groups = Vec::new();
    let mut remaining = value;
    while remaining > 0 {
        groups.push((remaining & 0x7F) as u8);
        remaining >>= 7;
    }
    groups.reverse();
    let last = groups.len() - 1;
    for (index, group) in groups.into_iter().enumerate() {
        out.push(if index == last { group } else { group | 0x80 });
    }
}

fn write_be_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

fn write_be_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[cfg(unix)]
#[derive(Debug, Clone)]
struct HubInfo {
    token: String,
    port: u16,
}

#[cfg(unix)]
struct HubGuard {
    child: Option<Child>,
}

#[cfg(unix)]
impl HubGuard {
    fn pid(&self) -> u32 {
        self.child
            .as_ref()
            .expect("hub process already collected")
            .id()
    }

    fn stop(mut self, timeout: Duration) -> ProcessOutput {
        let status = {
            let child = self.child.as_mut().expect("hub process already collected");
            wait_child(child, timeout)
        };
        let stdout = read_pipe(self.child.as_mut().and_then(|child| child.stdout.take()));
        let stderr = read_pipe(self.child.as_mut().and_then(|child| child.stderr.take()));
        self.child = None;
        ProcessOutput {
            status,
            stdout,
            stderr,
        }
    }
}

#[cfg(unix)]
impl Drop for HubGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(unix)]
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
    if port_text.is_empty() || !port_text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("baseUrl has an invalid port: {base_url}"));
    }
    let port: u16 = port_text
        .parse()
        .map_err(|_| format!("baseUrl has an invalid port: {base_url}"))?;
    if port == 0 {
        return Err("baseUrl must report the actual bound port, not 0".to_string());
    }
    Ok(HubInfo { token, port })
}

#[cfg(unix)]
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

#[cfg(unix)]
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

#[cfg(unix)]
fn spawn_hub(mut cmd: Command, home: &Path) -> (HubGuard, HubInfo) {
    let previous = fs::read(home.join("hub.json")).ok();
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|err| panic!("spawn {BIN}: {err}"));
    let info = wait_for_hub_info(&mut child, home, previous.as_deref());
    wait_until_serving(&mut child, &info);
    (HubGuard { child: Some(child) }, info)
}

#[cfg(unix)]
fn send_signal(guard: &HubGuard, signal: Signal) {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    let pid = Pid::from_raw(guard.pid() as i32);
    kill(pid, signal).expect("send signal to hub process");
}

#[cfg(unix)]
fn kill_process(guard: HubGuard) -> ProcessOutput {
    send_signal(&guard, Signal::SIGKILL);
    guard.stop(EXIT_TIMEOUT)
}

#[cfg(unix)]
fn shutdown_process(guard: HubGuard) -> ProcessOutput {
    send_signal(&guard, Signal::SIGTERM);
    guard.stop(EXIT_TIMEOUT)
}

#[cfg(unix)]
type Header = (String, String);

#[cfg(unix)]
type HeaderList = Vec<Header>;

#[cfg(unix)]
struct HttpResponse {
    status: u16,
    headers: HeaderList,
    body: Vec<u8>,
}

#[cfg(unix)]
impl HttpResponse {
    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|err| panic!("response is not JSON: {err}: {}", self.body_text()))
    }

    fn assert_no_secret(&self, token: &str) {
        assert!(
            !self.body_text().contains(token),
            "response body leaked token: {}",
            self.body_text()
        );
        for (name, value) in &self.headers {
            assert!(!name.contains(token), "response header name leaked token");
            assert!(
                !value.contains(token),
                "response header {name} leaked token: {value}"
            );
        }
    }
}

#[cfg(unix)]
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

#[cfg(unix)]
fn http_request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[Header],
    body: &[u8],
) -> HttpResponse {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, HTTP_TIMEOUT)
        .unwrap_or_else(|err| panic!("connect 127.0.0.1:{port}: {err}"));
    stream
        .set_read_timeout(Some(HTTP_TIMEOUT))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(HTTP_TIMEOUT))
        .expect("set write timeout");

    let mut head = format!("{method} {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    head.push_str("Connection: close\r\n\r\n");
    stream
        .write_all(head.as_bytes())
        .unwrap_or_else(|err| panic!("write request head: {err}"));
    if !body.is_empty() {
        stream
            .write_all(body)
            .unwrap_or_else(|err| panic!("write request body: {err}"));
    }
    stream.flush().expect("flush request");

    let mut reader = BufReader::new(stream);
    let mut response_head = Vec::new();
    loop {
        let mut line = Vec::new();
        let read = reader
            .read_until(b'\n', &mut line)
            .unwrap_or_else(|err| panic!("read response headers: {err}"));
        assert!(read > 0, "connection closed before response headers");
        response_head.extend_from_slice(&line);
        if response_head.ends_with(b"\r\n\r\n") {
            break;
        }
        assert!(
            response_head.len() < 64 * 1024,
            "response headers too large"
        );
    }

    let head_text = String::from_utf8(response_head).expect("response headers utf8");
    let mut lines = head_text.split("\r\n");
    let status_line = lines.next().expect("status line");
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    assert!(
        version.starts_with("HTTP/1."),
        "unexpected HTTP version in {status_line:?}"
    );
    let status: u16 = parts
        .next()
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

    let response_body = if chunked {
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

    HttpResponse {
        status,
        headers: response_headers,
        body: response_body,
    }
}

#[cfg(unix)]
fn host_header(info: &HubInfo) -> Header {
    ("Host".to_string(), format!("127.0.0.1:{}", info.port))
}

#[cfg(unix)]
fn auth_header(info: &HubInfo) -> Header {
    (
        "Authorization".to_string(),
        format!("Bearer {}", info.token),
    )
}

#[cfg(unix)]
fn header(name: &str, value: &str) -> Header {
    (name.to_string(), value.to_string())
}

#[cfg(unix)]
fn base_headers(info: &HubInfo) -> HeaderList {
    vec![host_header(info), auth_header(info)]
}

#[cfg(unix)]
fn json_headers(info: &HubInfo) -> HeaderList {
    vec![
        host_header(info),
        auth_header(info),
        header("Content-Type", "application/json"),
    ]
}

#[cfg(unix)]
fn get_meta(info: &HubInfo) -> HttpResponse {
    http_request(info.port, "GET", "/api/meta", &[host_header(info)], &[])
}

#[cfg(unix)]
fn assert_meta(info: &HubInfo, expected_hub_name: &str) {
    let response = get_meta(info);
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/meta, body: {}",
        response.body_text()
    );
    response.assert_no_secret(&info.token);
    let value = response.json();
    assert_eq!(
        value,
        json!({
            "hubName": expected_hub_name,
            "protocolVersion": PROTOCOL_VERSION,
        }),
        "unexpected /api/meta body: {}",
        response.body_text()
    );
}

#[cfg(unix)]
fn default_settings_json(hub_name: Option<&str>) -> Value {
    let mut value = json!({
        "modelRoleOverrides": {},
        "modelRoles": {
            "drone": {"modelId": "deepseek-v4-flash", "provider": "deepseek", "thinkingLevel": "high"},
            "mind": {"modelId": "deepseek-v4-flash", "provider": "deepseek", "thinkingLevel": "high"},
            "specialCircumstances": {"modelId": "glm-5.3-flashx", "provider": "zai", "thinkingLevel": "high"}
        },
        "providerStatus": [
            {"configured": false, "provider": "deepseek", "verification": "unverified"},
            {"configured": false, "provider": "zai", "verification": "unverified"}
        ]
    });
    if let Some(name) = hub_name {
        value
            .as_object_mut()
            .expect("settings object")
            .insert("hubName".to_string(), json!(name));
    }
    value
}

#[cfg(unix)]
fn assert_snapshot(
    info: &HubInfo,
    expected_hub_name: &str,
    expected_settings_hub_name: Option<&str>,
    expected_seq: u64,
    expected_record_id: Option<&str>,
) -> String {
    let response = http_request(info.port, "GET", "/api/snapshot", &base_headers(info), &[]);
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/snapshot, body: {}",
        response.body_text()
    );
    response.assert_no_secret(&info.token);

    let raw = response.json();
    assert_eq!(raw["hubName"], json!(expected_hub_name));
    assert_eq!(raw["seq"], json!(expected_seq));
    assert_eq!(
        raw["settings"],
        default_settings_json(expected_settings_hub_name),
        "unexpected snapshot settings: {}",
        response.body_text()
    );
    for key in [
        "cards",
        "devices",
        "drones",
        "sessions",
        "standingDirections",
        "tasks",
    ] {
        assert_eq!(
            raw[key],
            json!([]),
            "unexpected non-empty {key} in snapshot: {}",
            response.body_text()
        );
    }
    // The startup seed projects exactly one locked Personal Project (ADR 0012).
    let projects = raw["projects"]
        .as_array()
        .unwrap_or_else(|| panic!("projects must be an array: {}", response.body_text()));
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["key"], json!("PERSONAL"));
    assert_eq!(projects[0]["name"], json!("Personal"));
    assert_eq!(projects[0]["kind"], json!("personal"));
    assert_eq!(projects[0]["autonomy"], json!("local_merge"));
    assert_eq!(projects[0]["defaultRepoId"], Value::Null);
    assert_eq!(projects[0]["curvedBaseUrl"], Value::Null);
    assert_eq!(projects[0]["curvedProjectKey"], Value::Null);
    let record_id = raw["recordId"]
        .as_str()
        .unwrap_or_else(|| {
            panic!(
                "snapshot recordId must be a string: {}",
                response.body_text()
            )
        })
        .to_string();
    if let Some(expected) = expected_record_id {
        assert_eq!(record_id, expected, "snapshot recordId changed");
    }
    record_id
}

#[cfg(unix)]
fn assert_events(info: &HubInfo, expected: &[(u64, &str)]) {
    let response = http_request(
        info.port,
        "GET",
        "/api/events?afterSeq=0",
        &base_headers(info),
        &[],
    );
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/events?afterSeq=0, body: {}",
        response.body_text()
    );
    response.assert_no_secret(&info.token);

    let raw = response.json();
    let raw_events = raw["events"]
        .as_array()
        .unwrap_or_else(|| panic!("events must be an array: {}", response.body_text()));
    assert_eq!(
        raw_events.len(),
        expected.len() + 1,
        "unexpected events payload: {}",
        response.body_text()
    );
    // Index 0 is always the startup personal-project seed event; its project
    // id is generated, so only its safe facts are asserted here.
    let seed_event = &raw_events[0];
    assert_eq!(seed_event["seq"], json!(1));
    assert_eq!(seed_event["type"], json!(EVENT_PROJECT_CREATED));
    assert_eq!(seed_event["actor"], json!({ "kind": "host" }));
    assert!(
        seed_event["refs"]["projectId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    assert_eq!(
        seed_event["payload"],
        json!({
            "key": "PERSONAL",
            "name": "Personal",
            "kind": "personal",
            "autonomy": "local_merge",
        })
    );
    assert!(
        seed_event["createdAt"].is_string(),
        "createdAt must be a string: {}",
        response.body_text()
    );
    for (offset, (expected_seq, expected_name)) in expected.iter().enumerate() {
        let index = offset + 1;
        let raw_event = &raw_events[index];
        assert_eq!(raw_event["seq"], json!(*expected_seq));
        assert_eq!(raw_event["type"], json!(EVENT_HUB_NAME_SET));
        assert_eq!(raw_event["actor"], json!({ "kind": "host" }));
        assert_eq!(
            raw_event["refs"],
            json!({
                "projectId": null,
                "taskId": null,
                "droneId": null,
                "cardId": null,
                "sessionId": null,
            })
        );
        assert_eq!(raw_event["payload"], json!({ "hubName": *expected_name }));
        assert!(
            raw_event["createdAt"].is_string(),
            "createdAt must be a string: {}",
            response.body_text()
        );
    }
}

#[cfg(unix)]
fn post_command(info: &HubInfo, authenticated: bool, body: &str) -> HttpResponse {
    let headers = if authenticated {
        json_headers(info)
    } else {
        vec![
            host_header(info),
            header("Content-Type", "application/json"),
        ]
    };
    http_request(
        info.port,
        "POST",
        "/api/commands",
        &headers,
        body.as_bytes(),
    )
}

#[cfg(unix)]
fn assert_command_success(
    response: &HttpResponse,
    command_id: &str,
    expected_hub_name: &str,
    token: &str,
) -> Value {
    assert_eq!(
        response.status,
        200,
        "expected 200 from /api/commands, body: {}",
        response.body_text()
    );
    response.assert_no_secret(token);

    let raw = response.json();
    assert_eq!(
        raw,
        json!({
            "commandId": command_id,
            "result": {
                "type": "hub_name_set",
                "content": { "hubName": expected_hub_name },
            },
        }),
        "unexpected command response body: {}",
        response.body_text()
    );
    raw
}

#[cfg(unix)]
#[test]
fn clean_shutdown_marker_written_then_cleared_on_restart() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;

    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_meta(&info, "Tessik");
    assert!(home.join("hub.json").is_file(), "hub.json must be present");

    let output = shutdown_process(guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "clean shutdown must exit 0\nstderr: {}",
        output.stderr_str()
    );
    assert!(
        !home.join("hub.json").exists(),
        "clean shutdown must remove hub.json"
    );

    // The clean shutdown wrote the durable marker. Opening the store observes
    // it, and close_clean leaves it set again for the next Hub start.
    let store = Store::open(&home.join("hub.db")).expect("open store after clean shutdown");
    assert!(
        store.prior_clean_shutdown(),
        "clean shutdown must leave the clean-shutdown marker set"
    );
    store.close_clean().expect("re-arm clean-shutdown marker");

    // Startup with the marker present clears it and serves normally.
    let (restart_guard, restart_info) = spawn_hub(sandbox.command(), home);
    assert!(
        home.join("hub.json").is_file(),
        "restart with clean marker must write hub.json"
    );
    assert_meta(&restart_info, "Tessik");
    assert_snapshot(&restart_info, "Tessik", None, 1, None);
    assert_events(&restart_info, &[]);

    // Killing the restarted Hub must leave the marker clear: startup cleared
    // the prior clean marker before serving. Inspecting it afterwards would
    // otherwise look like a clean shutdown.
    let output = kill_process(restart_guard);
    assert!(
        !output.status.success(),
        "SIGKILL must not exit successfully\nstderr: {}",
        output.stderr_str()
    );
    let after_kill =
        Store::open(&home.join("hub.db")).expect("open store after restart was killed");
    assert!(
        !after_kill.prior_clean_shutdown(),
        "startup must clear the prior clean-shutdown marker"
    );
    after_kill.close_clean().expect("close check store cleanly");
}

#[cfg(unix)]
#[test]
fn unclean_shutdown_runs_integrity_check_and_resumes_with_state() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;

    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_meta(&info, "Tessik");
    let record_id = assert_snapshot(&info, "Tessik", None, 1, None);

    let response = post_command(&info, true, COMMAND_RECOVER_BODY);
    assert_command_success(&response, COMMAND_ID_RECOVER, "Recovered", &info.token);
    assert_meta(&info, "Recovered");
    assert_snapshot(&info, "Recovered", Some("Recovered"), 2, Some(&record_id));
    assert_events(&info, &[(2, "Recovered")]);

    // SIGKILL leaves no clean-shutdown marker. The next startup must run the
    // integrity check and resume service with committed state intact.
    let output = kill_process(guard);
    assert!(
        !output.status.success(),
        "SIGKILL must not exit successfully\nstderr: {}",
        output.stderr_str()
    );

    let (restart_guard, restart_info) = spawn_hub(sandbox.command(), home);
    assert!(
        home.join("hub.json").is_file(),
        "restart after unclean shutdown must write hub.json"
    );
    assert_meta(&restart_info, "Recovered");
    assert_snapshot(
        &restart_info,
        "Recovered",
        Some("Recovered"),
        2,
        Some(&record_id),
    );
    assert_events(&restart_info, &[(2, "Recovered")]);

    let output = shutdown_process(restart_guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "recovered Hub must shut down cleanly\nstderr: {}",
        output.stderr_str()
    );
}

#[test]
fn corrupt_database_is_refused_without_mutating_hub_db() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    seed_corrupt_db(home);

    let db_path = home.join("hub.db");
    let before = fs::read(&db_path).expect("read corrupt db before startup");
    assert!(
        before.len() >= 100 && &before[0..16] == b"SQLite format 3\0",
        "corrupt seed must keep a valid database header"
    );

    assert_startup_refusal(sandbox.command(), home, "store_corrupt");

    let after = fs::read(&db_path).expect("read corrupt db after refusal");
    assert_eq!(
        before, after,
        "corrupt refusal must not mutate hub.db bytes"
    );
}

#[test]
fn newer_schema_version_is_refused_without_mutation() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    seed_newer_schema_db(home);

    let db_path = home.join("hub.db");
    let before = fs::read(&db_path).expect("read newer-schema db before startup");

    assert_startup_refusal(sandbox.command(), home, "schema_too_new");

    let after = fs::read(&db_path).expect("read newer-schema db after refusal");
    assert_eq!(
        before, after,
        "newer-schema refusal must not mutate hub.db bytes"
    );
}

#[test]
fn failing_migration_rolls_back_schema_and_version() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;
    seed_migration_conflict_db(home);

    assert_startup_refusal(sandbox.command(), home, "migration_failed");

    let main_db = fs::read(home.join("hub.db")).expect("read hub.db after migration failure");
    assert!(main_db.len() >= 100, "hub.db header must remain intact");
    let user_version = u32::from_be_bytes([main_db[60], main_db[61], main_db[62], main_db[63]]);
    assert_eq!(
        user_version, 0,
        "failing migration must not advance user_version"
    );

    let mut inspected = main_db.clone();
    if let Ok(wal) = fs::read(home.join("hub.db-wal")) {
        inspected.extend_from_slice(&wal);
    }
    for table in [
        "meta",
        "events",
        "command_receipts",
        "artifacts",
        "artifact_links",
    ] {
        let needle = format!("CREATE TABLE {table} (");
        assert!(
            !contains_bytes(&inspected, needle.as_bytes()),
            "failing migration left partial baseline table {table}"
        );
    }
    assert!(
        contains_bytes(&main_db, b"CREATE TABLE settings (seed TEXT)"),
        "seeded conflicting object must remain untouched"
    );
}

#[cfg(unix)]
#[test]
fn committed_events_and_receipts_survive_crash_and_restart() {
    let _serial = serial();
    let sandbox = Sandbox::new();
    let home = &sandbox.home;

    let (guard, info) = spawn_hub(sandbox.command(), home);
    assert_meta(&info, "Tessik");
    let record_id = assert_snapshot(&info, "Tessik", None, 1, None);

    let mutate = post_command(&info, true, COMMAND_CRASH_BODY);
    let original_body = assert_command_success(&mutate, COMMAND_ID_CRASH, "CrashSafe", &info.token);
    assert_meta(&info, "CrashSafe");
    assert_snapshot(&info, "CrashSafe", Some("CrashSafe"), 2, Some(&record_id));
    assert_events(&info, &[(2, "CrashSafe")]);

    let output = kill_process(guard);
    assert!(
        !output.status.success(),
        "SIGKILL must not exit successfully\nstderr: {}",
        output.stderr_str()
    );

    let (restart_guard, restart_info) = spawn_hub(sandbox.command(), home);
    assert!(
        home.join("hub.json").is_file(),
        "restart after crash must write hub.json"
    );
    assert_meta(&restart_info, "CrashSafe");
    assert_snapshot(
        &restart_info,
        "CrashSafe",
        Some("CrashSafe"),
        2,
        Some(&record_id),
    );
    assert_events(&restart_info, &[(2, "CrashSafe")]);

    // Resending the same commandId returns the durable receipt and writes no
    // new event or sequence increment.
    let replay = post_command(&restart_info, true, COMMAND_CRASH_BODY);
    let replay_body =
        assert_command_success(&replay, COMMAND_ID_CRASH, "CrashSafe", &restart_info.token);
    assert_eq!(
        replay_body, original_body,
        "crash-restart replay must return the stored command result"
    );
    assert_meta(&restart_info, "CrashSafe");
    assert_snapshot(
        &restart_info,
        "CrashSafe",
        Some("CrashSafe"),
        2,
        Some(&record_id),
    );
    assert_events(&restart_info, &[(2, "CrashSafe")]);

    let output = shutdown_process(restart_guard);
    assert_eq!(
        output.status.code(),
        Some(0),
        "recovered Hub must shut down cleanly\nstderr: {}",
        output.stderr_str()
    );
}
