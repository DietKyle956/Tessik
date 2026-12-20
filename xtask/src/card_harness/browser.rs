//! Headless browser driver for Card frame containment checks.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tungstenite::{Message, WebSocket};

const REPORT_ID: &str = "tessik-containment-report";
const DEVTOOLS_ACTIVE_PORT_FILE: &str = "DevToolsActivePort";
const MAX_STDERR_CHARS: usize = 2048;
const BROWSER_ENV: &str = "TESSIK_CARD_BROWSER";
const NO_SANDBOX_ENV: &str = "TESSIK_CARD_BROWSER_NO_SANDBOX";
const REPORT_WAIT_SCRIPT: &str = r#"
new Promise((resolve, reject) => {
  const readReport = () => {
    const element = document.getElementById("tessik-containment-report");
    if (element && typeof element.textContent === "string" && element.textContent.length > 0) {
      return element.textContent;
    }
    const fallback = globalThis.__tessikContainmentReport;
    if (typeof fallback === "string") {
      return fallback;
    }
    if (fallback !== undefined && fallback !== null) {
      return JSON.stringify(fallback);
    }
    return "";
  };
  const check = () => {
    try {
      if (
        document.documentElement &&
        document.documentElement.dataset.tessikContainmentDone === "1"
      ) {
        resolve(readReport());
        return;
      }
      setTimeout(check, 25);
    } catch (error) {
      reject(error);
    }
  };
  check();
});
"#;
const BROWSER_NAMES: &[&str] = &[
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google-chrome-stable",
    "chrome",
];

#[cfg(target_os = "macos")]
const PLATFORM_BROWSERS: &[&str] = &[
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
];

#[cfg(target_os = "windows")]
const PLATFORM_BROWSERS: &[&str] = &[
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
];

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const PLATFORM_BROWSERS: &[&str] = &[];

/// Locate a Chromium/Chrome executable from the environment or standard locations.
pub fn discover_browser() -> Result<PathBuf, BrowserError> {
    let env_override = std::env::var(BROWSER_ENV).ok();
    let path_var = std::env::var_os("PATH");
    discover_browser_with(
        env_override.as_deref(),
        path_var.as_deref(),
        &is_usable_browser,
    )
}

fn discover_browser_with(
    env_override: Option<&str>,
    path_var: Option<&OsStr>,
    is_usable: &dyn Fn(&Path) -> bool,
) -> Result<PathBuf, BrowserError> {
    let mut tried = Vec::new();
    // An explicit override is authoritative; never silently substitute another binary.
    if let Some(override_path) = env_override.filter(|value| !value.is_empty()) {
        let candidate = PathBuf::from(override_path);
        push_unique(&mut tried, &candidate);
        if is_usable(&candidate) {
            return Ok(candidate);
        }
        return Err(BrowserError::Unavailable(tried.join(", ")));
    }
    let path_dirs: Vec<PathBuf> = path_var
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    // Browser names are prioritized in declaration order; PATH directory order breaks ties.
    for name in BROWSER_NAMES {
        for dir in &path_dirs {
            let candidate = dir.join(name);
            push_unique(&mut tried, &candidate);
            if is_usable(&candidate) {
                return Ok(candidate);
            }
        }
    }
    for candidate in PLATFORM_BROWSERS {
        let candidate = PathBuf::from(candidate);
        push_unique(&mut tried, &candidate);
        if is_usable(&candidate) {
            return Ok(candidate);
        }
    }
    let message = if tried.is_empty() {
        "none".to_owned()
    } else {
        tried.join(", ")
    };
    Err(BrowserError::Unavailable(message))
}

fn push_unique(tried: &mut Vec<String>, candidate: &Path) {
    let rendered = candidate.to_string_lossy().into_owned();
    if !tried.contains(&rendered) {
        tried.push(rendered);
    }
}

fn is_usable_browser(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn base_launch_args() -> Vec<OsString> {
    [
        "--headless",
        "--disable-gpu",
        "--disable-background-networking",
        "--disable-component-update",
        "--disable-sync",
        "--disable-extensions",
        "--no-first-run",
        "--no-default-browser-check",
        "--mute-audio",
        "--hide-scrollbars",
        "--disable-dev-shm-usage",
    ]
    .into_iter()
    .map(OsString::from)
    .collect()
}

fn build_launch_args(
    virtual_time_ms: u64,
    user_data_dir: &Path,
    url: &str,
    no_sandbox: bool,
) -> Vec<OsString> {
    let mut args = base_launch_args();
    let mut user_data_arg = OsString::from("--user-data-dir=");
    user_data_arg.push(user_data_dir);
    args.push(user_data_arg);
    if no_sandbox {
        args.push(OsString::from("--no-sandbox"));
    }
    args.push(OsString::from(format!(
        "--virtual-time-budget={virtual_time_ms}"
    )));
    args.push(OsString::from("--dump-dom"));
    args.push(OsString::from(url));
    args
}

fn build_cdp_launch_args(user_data_dir: &Path, no_sandbox: bool) -> Vec<OsString> {
    let mut args = base_launch_args();
    args.push(OsString::from("--remote-debugging-port=0"));
    let mut user_data_arg = OsString::from("--user-data-dir=");
    user_data_arg.push(user_data_dir);
    args.push(user_data_arg);
    if no_sandbox {
        args.push(OsString::from("--no-sandbox"));
    }
    args.push(OsString::from("about:blank"));
    args
}

#[cfg(unix)]
fn configure_process_group(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(unix))]
fn configure_process_group(_command: &mut std::process::Command) {}

fn spawn_browser(command: &mut std::process::Command) -> Result<std::process::Child, BrowserError> {
    // A freshly-written executable can transiently report ETXTBSY when another
    // process briefly inherits its write descriptor across fork/exec.
    let mut attempt = 0u32;
    loop {
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(error) if attempt < 5 && error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(10 * u64::from(attempt)));
            }
            Err(error) => return Err(BrowserError::Spawn(error)),
        }
    }
}

fn should_disable_sandbox(env_value: Option<&str>, running_as_root: bool) -> bool {
    env_value == Some("1") || running_as_root
}

fn current_user_is_root() -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
            return false;
        };
        status
            .lines()
            .find_map(|line| line.strip_prefix("Uid:"))
            .and_then(|rest| rest.split_whitespace().nth(1))
            .is_some_and(|effective_uid| effective_uid == "0")
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .is_some_and(|output| String::from_utf8_lossy(&output.stdout).trim() == "0")
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Dump the rendered DOM for `url` using a headless Chromium/Chrome process.
pub fn dump_dom(url: &str, options: &BrowserOptions) -> Result<String, BrowserError> {
    let browser = discover_browser()?;
    dump_dom_with_browser(&browser, url, options)
}

/// Load `url` and return the raw containment report JSON from its DOM.
pub fn load_containment_report(
    url: &str,
    options: &BrowserOptions,
) -> Result<String, BrowserError> {
    let browser = discover_browser()?;
    load_containment_report_with_browser(&browser, url, options)
}

fn load_containment_report_with_browser(
    browser: &Path,
    url: &str,
    options: &BrowserOptions,
) -> Result<String, BrowserError> {
    let deadline = Instant::now() + options.timeout;
    let workspace = tempfile::tempdir().map_err(BrowserError::Spawn)?;
    let profile_dir = workspace.path().join("profile");
    std::fs::create_dir_all(&profile_dir).map_err(BrowserError::Spawn)?;
    let stderr_path = workspace.path().join("stderr");
    let stdout_file =
        std::fs::File::create(workspace.path().join("stdout")).map_err(BrowserError::Spawn)?;
    let stderr_file = std::fs::File::create(&stderr_path).map_err(BrowserError::Spawn)?;
    let no_sandbox_env = std::env::var(NO_SANDBOX_ENV).ok();
    let running_as_root = no_sandbox_env.as_deref() != Some("1") && current_user_is_root();
    let no_sandbox = should_disable_sandbox(no_sandbox_env.as_deref(), running_as_root);
    let args = build_cdp_launch_args(&profile_dir, no_sandbox);
    let mut command = std::process::Command::new(browser);
    command
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(stdout_file))
        .stderr(std::process::Stdio::from(stderr_file));
    configure_process_group(&mut command);
    let spawned = spawn_browser(&mut command)?;
    drop(command);
    let mut child = BrowserChild::new(spawned);
    let port = wait_for_devtools_port(&mut child, &profile_dir, &stderr_path, deadline)?;
    let websocket_url = wait_for_page_websocket_url(port, deadline)?;
    let mut cdp = CdpClient::connect(&websocket_url, deadline)?;
    let report = cdp.load_report(url)?;
    drop(cdp);
    child.terminate();
    Ok(report)
}

struct BrowserChild {
    child: std::process::Child,
    reaped: bool,
}

impl BrowserChild {
    fn new(child: std::process::Child) -> Self {
        Self {
            child,
            reaped: false,
        }
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let status = self.child.try_wait()?;
        if status.is_some() {
            self.reaped = true;
        }
        Ok(status)
    }

    fn terminate(&mut self) {
        if !self.reaped {
            terminate_child(&mut self.child);
            self.reaped = true;
        }
    }
}

impl Drop for BrowserChild {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn remaining_time(deadline: Instant) -> Result<Duration, BrowserError> {
    let now = Instant::now();
    if now >= deadline {
        Err(BrowserError::TimedOut)
    } else {
        Ok(deadline - now)
    }
}

fn wait_for_devtools_port(
    browser: &mut BrowserChild,
    profile_dir: &Path,
    stderr_path: &Path,
    deadline: Instant,
) -> Result<u16, BrowserError> {
    let active_port_path = profile_dir.join(DEVTOOLS_ACTIVE_PORT_FILE);
    loop {
        if let Ok(contents) = std::fs::read_to_string(&active_port_path)
            && let Some(port) = parse_devtools_active_port(&contents)
        {
            return Ok(port);
        }
        if let Some(status) = browser.try_wait().map_err(BrowserError::Spawn)? {
            let stderr = std::fs::read(stderr_path).unwrap_or_default();
            return Err(BrowserError::Exit {
                code: status.code(),
                stderr: sanitize_detail(&String::from_utf8_lossy(&stderr)),
            });
        }
        if Instant::now() >= deadline {
            return Err(BrowserError::TimedOut);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn parse_devtools_active_port(contents: &str) -> Option<u16> {
    let line = contents
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    let port = line.parse::<u16>().ok()?;
    (port != 0).then_some(port)
}

fn wait_for_page_websocket_url(port: u16, deadline: Instant) -> Result<String, BrowserError> {
    loop {
        let last_detail = match fetch_page_websocket_url(port, deadline) {
            Ok(url) => return Ok(url),
            Err(BrowserError::TimedOut) => return Err(BrowserError::TimedOut),
            Err(BrowserError::Protocol(detail)) => detail,
            Err(other) => return Err(other),
        };
        let now = Instant::now();
        if now >= deadline {
            return Err(BrowserError::Protocol(format!(
                "browser DevTools endpoint unavailable: {last_detail}"
            )));
        }
        std::thread::sleep(Duration::from_millis(10).min(deadline - now));
    }
}

fn fetch_page_websocket_url(port: u16, deadline: Instant) -> Result<String, BrowserError> {
    let body = http_get(port, "/json/list", deadline)?;
    select_page_websocket_url(&body)
}

fn http_get(port: u16, path: &str, deadline: Instant) -> Result<String, BrowserError> {
    let mut stream = connect_tcp("127.0.0.1", port, deadline)?;
    apply_stream_timeout(&stream, deadline)?;
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|error| map_io_error(error, deadline))?;
    stream
        .flush()
        .map_err(|error| map_io_error(error, deadline))?;
    let mut response = Vec::new();
    let mut header_end: Option<usize> = None;
    let mut content_length: Option<usize> = None;
    loop {
        let mut chunk = [0u8; 4096];
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                response.extend_from_slice(&chunk[..count]);
                if header_end.is_none()
                    && let Some(index) = find_bytes(&response, b"\r\n\r\n")
                {
                    header_end = Some(index + 4);
                    content_length = parse_content_length(&response[..index]);
                }
                if let (Some(start), Some(length)) = (header_end, content_length)
                    && response.len() >= start.saturating_add(length)
                {
                    break;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(map_io_error(error, deadline)),
        }
    }
    parse_http_response(&response)
}

fn parse_http_response(raw: &[u8]) -> Result<String, BrowserError> {
    let header_end = find_bytes(raw, b"\r\n\r\n").ok_or_else(|| {
        BrowserError::Protocol("browser DevTools HTTP response has no headers".into())
    })?;
    let header_text = String::from_utf8_lossy(&raw[..header_end]);
    let status = header_text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok());
    if status != Some(200) {
        let rendered = status
            .map(|code| code.to_string())
            .unwrap_or_else(|| "missing".to_string());
        return Err(BrowserError::Protocol(format!(
            "browser DevTools HTTP status {rendered}"
        )));
    }
    let body = &raw[header_end + 4..];
    let body = match parse_content_length(&raw[..header_end]) {
        Some(length) => body.get(..length).ok_or_else(|| {
            BrowserError::Protocol("browser DevTools HTTP body is truncated".into())
        })?,
        None => body,
    };
    String::from_utf8(body.to_vec())
        .map_err(|_| BrowserError::Protocol("browser DevTools HTTP body is not UTF-8".into()))
}

fn parse_content_length(headers: &[u8]) -> Option<usize> {
    let text = String::from_utf8_lossy(headers);
    for line in text.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            return value.trim().parse::<usize>().ok();
        }
    }
    None
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn select_page_websocket_url(targets_json: &str) -> Result<String, BrowserError> {
    let targets: serde_json::Value = serde_json::from_str(targets_json).map_err(|_| {
        BrowserError::Protocol("browser DevTools target list is invalid JSON".into())
    })?;
    let targets = targets.as_array().ok_or_else(|| {
        BrowserError::Protocol("browser DevTools target list is not an array".into())
    })?;
    for target in targets {
        if target.get("type").and_then(serde_json::Value::as_str) != Some("page") {
            continue;
        }
        if let Some(url) = target
            .get("webSocketDebuggerUrl")
            .and_then(serde_json::Value::as_str)
            .filter(|url| !url.is_empty())
        {
            return Ok(url.to_owned());
        }
    }
    Err(BrowserError::Protocol(
        "browser DevTools has no page target".into(),
    ))
}

fn parse_ws_url(url: &str) -> Result<(String, u16, String), BrowserError> {
    let invalid = || BrowserError::Protocol("browser DevTools WebSocket URL is invalid".into());
    let rest = url.strip_prefix("ws://").ok_or_else(invalid)?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let (host, port) = authority.rsplit_once(':').ok_or_else(invalid)?;
    if host.is_empty() {
        return Err(invalid());
    }
    let port = port.parse::<u16>().map_err(|_| invalid())?;
    if port == 0 {
        return Err(invalid());
    }
    Ok((host.to_owned(), port, path.to_owned()))
}

fn connect_tcp(host: &str, port: u16, deadline: Instant) -> Result<TcpStream, BrowserError> {
    let addresses = (host, port).to_socket_addrs().map_err(|error| {
        BrowserError::Protocol(sanitize_detail(&format!(
            "resolve browser DevTools address: {error}"
        )))
    })?;
    let mut last_error: Option<std::io::Error> = None;
    for address in addresses {
        let remaining = remaining_time(deadline)?;
        match TcpStream::connect_timeout(&address, remaining) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                return Err(BrowserError::TimedOut);
            }
            Err(error) => last_error = Some(error),
        }
    }
    let detail = last_error
        .map(|error| error.to_string())
        .unwrap_or_else(|| "no address resolved".to_string());
    Err(BrowserError::Protocol(sanitize_detail(&format!(
        "connect browser DevTools: {detail}"
    ))))
}

fn apply_stream_timeout(stream: &TcpStream, deadline: Instant) -> Result<(), BrowserError> {
    let remaining = remaining_time(deadline)?;
    stream
        .set_read_timeout(Some(remaining))
        .map_err(BrowserError::Spawn)?;
    stream
        .set_write_timeout(Some(remaining))
        .map_err(BrowserError::Spawn)?;
    Ok(())
}

fn map_io_error(error: std::io::Error, deadline: Instant) -> BrowserError {
    if matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    ) || Instant::now() >= deadline
    {
        BrowserError::TimedOut
    } else {
        BrowserError::Protocol(sanitize_detail(&error.to_string()))
    }
}

fn map_ws_error(error: tungstenite::Error, deadline: Instant) -> BrowserError {
    match error {
        tungstenite::Error::Io(io_error) => map_io_error(io_error, deadline),
        other => {
            if Instant::now() >= deadline {
                BrowserError::TimedOut
            } else {
                BrowserError::Protocol(sanitize_detail(&other.to_string()))
            }
        }
    }
}

struct CdpClient {
    socket: WebSocket<TcpStream>,
    next_id: u64,
    deadline: Instant,
    pending_events: Vec<serde_json::Value>,
    capture_events: bool,
}

impl CdpClient {
    fn connect(ws_url: &str, deadline: Instant) -> Result<Self, BrowserError> {
        let (host, port, _path) = parse_ws_url(ws_url)?;
        let stream = connect_tcp(&host, port, deadline)?;
        apply_stream_timeout(&stream, deadline)?;
        let (socket, _response) = match tungstenite::client(ws_url, stream) {
            Ok(pair) => pair,
            Err(tungstenite::HandshakeError::Failure(error)) => {
                return Err(map_ws_error(error, deadline));
            }
            Err(tungstenite::HandshakeError::Interrupted(_)) => {
                if Instant::now() >= deadline {
                    return Err(BrowserError::TimedOut);
                }
                return Err(BrowserError::Protocol(
                    "browser WebSocket handshake was interrupted".into(),
                ));
            }
        };
        Ok(Self {
            socket,
            next_id: 1,
            deadline,
            pending_events: Vec::new(),
            capture_events: true,
        })
    }

    fn send_command(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<u64, BrowserError> {
        let id = self.next_id;
        self.next_id += 1;
        let message = serde_json::json!({
            "id": id,
            "method": method,
            "params": params,
        });
        apply_stream_timeout(self.socket.get_ref(), self.deadline)?;
        self.socket
            .send(Message::text(message.to_string()))
            .map_err(|error| map_ws_error(error, self.deadline))?;
        Ok(id)
    }

    fn read_message(&mut self) -> Result<Message, BrowserError> {
        apply_stream_timeout(self.socket.get_ref(), self.deadline)?;
        self.socket
            .read()
            .map_err(|error| map_ws_error(error, self.deadline))
    }

    fn read_json_message(&mut self) -> Result<serde_json::Value, BrowserError> {
        loop {
            match self.read_message()? {
                Message::Text(text) => {
                    return serde_json::from_str(text.as_str()).map_err(|_| {
                        BrowserError::Protocol("browser sent invalid DevTools JSON".into())
                    });
                }
                Message::Binary(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {
                    continue;
                }
                Message::Close(_) => {
                    return Err(BrowserError::Protocol(
                        "browser closed the DevTools connection".into(),
                    ));
                }
            }
        }
    }

    fn wait_for_response(&mut self, id: u64) -> Result<serde_json::Value, BrowserError> {
        loop {
            let value = self.read_json_message()?;
            if value.get("id").and_then(serde_json::Value::as_u64) == Some(id) {
                return Ok(value);
            }
            if value.get("method").is_some() && self.capture_events {
                self.pending_events.push(value);
            }
        }
    }

    fn wait_for_event(&mut self, method: &str) -> Result<serde_json::Value, BrowserError> {
        if let Some(index) = self.pending_events.iter().position(|event| {
            event.get("method").and_then(serde_json::Value::as_str) == Some(method)
        }) {
            return Ok(self.pending_events.remove(index));
        }
        loop {
            let value = self.read_json_message()?;
            if value.get("method").and_then(serde_json::Value::as_str) == Some(method) {
                return Ok(value);
            }
            if value.get("method").is_some() && self.capture_events {
                self.pending_events.push(value);
            }
        }
    }

    fn add_command(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, BrowserError> {
        let id = self.send_command(method, params)?;
        let response = self.wait_for_response(id)?;
        check_cdp_error(&response)?;
        Ok(response)
    }

    fn load_report(&mut self, url: &str) -> Result<String, BrowserError> {
        self.add_command("Page.enable", serde_json::json!({}))?;
        self.pending_events.clear();
        let navigate = self.add_command("Page.navigate", serde_json::json!({"url": url}))?;
        if let Some(error_text) = navigate
            .pointer("/result/errorText")
            .and_then(serde_json::Value::as_str)
        {
            return Err(BrowserError::Protocol(format!(
                "browser navigation failed: {}",
                sanitize_detail(error_text)
            )));
        }
        self.wait_for_event("Page.loadEventFired")?;
        self.capture_events = false;
        self.pending_events.clear();
        let evaluate = self.add_command(
            "Runtime.evaluate",
            serde_json::json!({
                "expression": REPORT_WAIT_SCRIPT,
                "awaitPromise": true,
                "returnByValue": true,
            }),
        )?;
        parse_cdp_evaluate_response(&evaluate)
    }
}

fn check_cdp_error(response: &serde_json::Value) -> Result<(), BrowserError> {
    if let Some(error) = response.get("error") {
        let message = error
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| error.to_string());
        return Err(BrowserError::Protocol(format!(
            "browser rejected command: {}",
            sanitize_detail(&message)
        )));
    }
    Ok(())
}

fn parse_cdp_evaluate_response(response: &serde_json::Value) -> Result<String, BrowserError> {
    check_cdp_error(response)?;
    let result = response
        .get("result")
        .ok_or_else(|| BrowserError::Protocol("browser returned no evaluate result".into()))?;
    if let Some(exception) = result.get("exceptionDetails") {
        let detail = exception
            .get("exception")
            .and_then(|exception| exception.get("description"))
            .and_then(serde_json::Value::as_str)
            .or_else(|| exception.get("text").and_then(serde_json::Value::as_str))
            .unwrap_or("unknown page script error");
        return Err(BrowserError::Script(sanitize_page_error(detail)));
    }
    let value = result
        .get("result")
        .and_then(|inner| inner.get("value"))
        .and_then(serde_json::Value::as_str);
    match value {
        Some(report) if !report.is_empty() => Ok(report.to_owned()),
        _ => Err(BrowserError::MissingReport),
    }
}

fn dump_dom_with_browser(
    browser: &Path,
    url: &str,
    options: &BrowserOptions,
) -> Result<String, BrowserError> {
    let workspace = tempfile::tempdir().map_err(BrowserError::Spawn)?;
    let profile_dir = workspace.path().join("profile");
    std::fs::create_dir_all(&profile_dir).map_err(BrowserError::Spawn)?;
    let stdout_path = workspace.path().join("stdout");
    let stderr_path = workspace.path().join("stderr");
    let stdout_file = std::fs::File::create(&stdout_path).map_err(BrowserError::Spawn)?;
    let stderr_file = std::fs::File::create(&stderr_path).map_err(BrowserError::Spawn)?;
    let no_sandbox_env = std::env::var(NO_SANDBOX_ENV).ok();
    let running_as_root = no_sandbox_env.as_deref() != Some("1") && current_user_is_root();
    let no_sandbox = should_disable_sandbox(no_sandbox_env.as_deref(), running_as_root);
    let args = build_launch_args(options.virtual_time_ms, &profile_dir, url, no_sandbox);
    let deadline = Instant::now() + options.timeout;
    // Redirect both streams to files so neither can fill a pipe and block the browser.
    let mut command = std::process::Command::new(browser);
    command
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(stdout_file))
        .stderr(std::process::Stdio::from(stderr_file));
    configure_process_group(&mut command);
    let mut child = spawn_browser(&mut command)?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    terminate_child(&mut child);
                    return Err(BrowserError::TimedOut);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                terminate_child(&mut child);
                return Err(BrowserError::Spawn(error));
            }
        }
    };
    if !status.success() {
        let stderr = std::fs::read(&stderr_path).map_err(BrowserError::Spawn)?;
        return Err(BrowserError::Exit {
            code: status.code(),
            stderr: truncate_stderr(&String::from_utf8_lossy(&stderr)),
        });
    }
    let stdout = std::fs::read(&stdout_path).map_err(BrowserError::Spawn)?;
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

fn terminate_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        use nix::sys::signal::{Signal, killpg};
        use nix::unistd::Pid;
        if let Ok(pid) = i32::try_from(child.id()) {
            let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Headless browser run limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserOptions {
    /// Virtual time budget passed to Chromium before dumping the DOM.
    /// Used only by [`dump_dom`]; the CDP report loader waits in real time.
    pub virtual_time_ms: u64,
    /// Wall-clock deadline for the browser process and report wait.
    pub timeout: Duration,
}

impl Default for BrowserOptions {
    fn default() -> Self {
        Self {
            virtual_time_ms: 30_000,
            timeout: Duration::from_secs(60),
        }
    }
}

/// Errors returned by the headless browser driver.
#[derive(Debug)]
pub enum BrowserError {
    /// No usable Chromium/Chrome executable was found.
    Unavailable(String),
    /// The browser process could not be spawned or its output read.
    Spawn(std::io::Error),
    /// The browser exceeded the wall-clock timeout and was killed.
    TimedOut,
    /// The browser exited unsuccessfully.
    Exit {
        /// Exit code when the process exited normally.
        code: Option<i32>,
        /// Bounded browser stderr.
        stderr: String,
    },
    /// The page DOM does not contain the containment report element.
    MissingReport,
    /// The browser DevTools protocol exchange failed.
    Protocol(String),
    /// Page script rejected while producing the containment report.
    Script(String),
}

impl fmt::Display for BrowserError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(tried) => {
                write!(
                    formatter,
                    "no Chromium/Chrome browser found (tried: {tried})"
                )
            }
            Self::Spawn(error) => write!(formatter, "failed to launch browser: {error}"),
            Self::TimedOut => formatter.write_str("browser timed out"),
            Self::Exit { code, stderr } => {
                match code {
                    Some(code) => write!(formatter, "browser exited with status {code}")?,
                    None => formatter.write_str("browser terminated without an exit status")?,
                }
                if !stderr.is_empty() {
                    write!(formatter, ": {stderr}")?;
                }
                Ok(())
            }
            Self::MissingReport => {
                formatter.write_str("browser DOM is missing the tessik containment report")
            }
            Self::Protocol(detail) => {
                write!(formatter, "browser DevTools protocol error: {detail}")
            }
            Self::Script(detail) => {
                write!(formatter, "browser page script failed: {detail}")
            }
        }
    }
}

impl std::error::Error for BrowserError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(error) => Some(error),
            _ => None,
        }
    }
}

fn truncate_stderr(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.chars().count() <= MAX_STDERR_CHARS {
        return trimmed.to_owned();
    }
    let mut truncated: String = trimmed.chars().take(MAX_STDERR_CHARS).collect();
    truncated.push_str("... [truncated]");
    truncated
}

fn sanitize_detail(detail: &str) -> String {
    let sanitized: String = detail
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    truncate_stderr(&sanitized)
}

fn sanitize_page_error(detail: &str) -> String {
    let first_line = detail
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("unknown page script error");
    sanitize_detail(first_line)
}

fn find_report_content(dom: &str) -> Option<&str> {
    let mut cursor = 0;
    while let Some(offset) = dom[cursor..].find('<') {
        let start = cursor + offset;
        if let Some((content_start, content_end)) = report_element_bounds(&dom[start..]) {
            return Some(&dom[start + content_start..start + content_end]);
        }
        cursor = start + 1;
    }
    None
}

fn report_element_bounds(tag: &str) -> Option<(usize, usize)> {
    let after_lt = tag.strip_prefix('<')?;
    let after_lt_bytes = after_lt.as_bytes();
    if after_lt_bytes.len() < 3 || !after_lt_bytes[..3].eq_ignore_ascii_case(b"pre") {
        return None;
    }
    let next = after_lt[3..].chars().next()?;
    if !(next.is_ascii_whitespace() || next == '>' || next == '/') {
        return None;
    }
    let tag_end = find_tag_end(tag)?;
    let attrs = &tag[1 + 3..tag_end];
    if attrs.trim_end().ends_with('/') || !has_report_id(attrs) {
        return None;
    }
    let content_start = tag_end + 1;
    let content_rest = &tag[content_start..];
    let (closing_start, _) = find_closing_tag(content_rest, "pre")?;
    Some((content_start, content_start + closing_start))
}

fn find_tag_end(tag: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (index, ch) in tag.char_indices() {
        match quote {
            Some(active) => {
                if ch == active {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '>' => return Some(index),
                _ => {}
            },
        }
    }
    None
}

fn has_report_id(attrs: &str) -> bool {
    let bytes = attrs.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b'/') {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let name_start = index;
        while index < bytes.len()
            && !bytes[index].is_ascii_whitespace()
            && !matches!(bytes[index], b'=' | b'/' | b'>')
        {
            index += 1;
        }
        let name_end = index;
        if name_start == name_end {
            index += 1;
            continue;
        }
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() || bytes[index] != b'=' {
            continue;
        }
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        let value_start;
        let value_end;
        let first = bytes[index];
        if first == b'"' || first == b'\'' {
            index += 1;
            value_start = index;
            while index < bytes.len() && bytes[index] != first {
                index += 1;
            }
            value_end = index;
            if index < bytes.len() {
                index += 1;
            }
        } else {
            value_start = index;
            while index < bytes.len() && !bytes[index].is_ascii_whitespace() && bytes[index] != b'>'
            {
                index += 1;
            }
            value_end = index;
        }
        if attrs[name_start..name_end].eq_ignore_ascii_case("id")
            && attrs[value_start..value_end].eq(REPORT_ID)
        {
            return true;
        }
    }
    false
}

fn find_closing_tag(haystack: &str, name: &str) -> Option<(usize, usize)> {
    let mut cursor = 0;
    while let Some(offset) = haystack[cursor..].find('<') {
        let start = cursor + offset;
        let after_lt = &haystack[start + 1..];
        if let Some(after_slash) = after_lt.strip_prefix('/') {
            let bytes = after_slash.as_bytes();
            if bytes.len() >= name.len()
                && bytes[..name.len()].eq_ignore_ascii_case(name.as_bytes())
            {
                let next_ok = after_slash[name.len()..]
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_whitespace() || ch == '>');
                if next_ok {
                    let tag_end = find_tag_end(&haystack[start..])?;
                    let end = start + tag_end + 1;
                    return Some((start, end));
                }
            }
        }
        cursor = start + 1;
    }
    None
}

fn decode_html_entities(input: &str) -> String {
    let mut decoded = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(offset) = rest.find('&') {
        decoded.push_str(&rest[..offset]);
        let entity = &rest[offset..];
        if let Some((text, consumed)) = decode_entity(entity) {
            decoded.push_str(&text);
            rest = &entity[consumed..];
        } else {
            decoded.push('&');
            rest = &entity[1..];
        }
    }
    decoded.push_str(rest);
    decoded
}

fn decode_entity(entity: &str) -> Option<(String, usize)> {
    const NAMED: &[(&str, &str)] = &[
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&amp;", "&"),
        ("&quot;", "\""),
        ("&apos;", "'"),
        ("&nbsp;", "\u{00a0}"),
    ];
    for (encoded, replacement) in NAMED {
        if entity.starts_with(encoded) {
            return Some(((*replacement).to_owned(), encoded.len()));
        }
    }
    let numeric = entity.strip_prefix("&#")?;
    let semicolon = numeric
        .as_bytes()
        .iter()
        .take(20)
        .position(|byte| *byte == b';')?;
    let digits = &numeric[..semicolon];
    if digits.is_empty() || digits.len() > 16 {
        return None;
    }
    let value = if let Some(hex) = digits
        .strip_prefix('x')
        .or_else(|| digits.strip_prefix('X'))
    {
        if hex.is_empty() {
            return None;
        }
        u32::from_str_radix(hex, 16).ok()?
    } else {
        if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u32>().ok()?
    };
    let ch = char::from_u32(value)?;
    Some((ch.to_string(), semicolon + 3))
}

/// Extract the raw containment report JSON from a serialized DOM document.
pub fn extract_report(dom: &str) -> Result<String, BrowserError> {
    let content = find_report_content(dom).ok_or(BrowserError::MissingReport)?;
    Ok(decode_html_entities(content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    #[cfg(unix)]
    use std::io::{Read, Write};
    use std::path::PathBuf;
    #[cfg(unix)]
    use std::sync::atomic::{AtomicBool, Ordering};
    #[cfg(unix)]
    use std::sync::{Arc, Mutex};
    #[cfg(unix)]
    use std::time::Instant;

    #[test]
    fn extract_report_reads_standard_pre_element() {
        let dom = r#"<!DOCTYPE html><html><body><pre id="tessik-containment-report">{"ok":true}</pre></body></html>"#;
        assert_eq!(extract_report(dom).unwrap(), r#"{"ok":true}"#);
    }

    #[test]
    fn extract_report_decodes_html_entities() {
        let dom = r#"<pre id="tessik-containment-report">{&quot;a&quot;:&quot;&lt;tag&gt; &amp; &#39;x&#39;&quot;,&quot;dec&quot;:&#65;&#x42;&#X43;,&quot;double&quot;:&amp;lt;,&quot;unknown&quot;:&unknown;}</pre>"#;
        assert_eq!(
            extract_report(dom).unwrap(),
            r#"{"a":"<tag> & 'x'","dec":ABC,"double":&lt;,"unknown":&unknown;}"#
        );
    }

    #[test]
    fn extract_report_finds_element_with_extra_attributes_and_single_quotes() {
        let dom =
            "<PRE class='report' id='tessik-containment-report' data-x='>'>{\"ok\": true}</PRE>";
        assert_eq!(extract_report(dom).unwrap(), "{\"ok\": true}");
    }

    #[test]
    fn default_browser_options_have_bounded_budget_and_timeout() {
        let options = BrowserOptions::default();
        assert_eq!(options.virtual_time_ms, 30_000);
        assert_eq!(options.timeout, Duration::from_secs(60));
    }

    #[test]
    fn browser_errors_display_concise_messages() {
        assert_eq!(
            BrowserError::Unavailable("/opt/a, /opt/b".into()).to_string(),
            "no Chromium/Chrome browser found (tried: /opt/a, /opt/b)"
        );
        assert_eq!(BrowserError::TimedOut.to_string(), "browser timed out");
        assert_eq!(
            BrowserError::MissingReport.to_string(),
            "browser DOM is missing the tessik containment report"
        );
        let exit = BrowserError::Exit {
            code: Some(7),
            stderr: "boom".into(),
        };
        assert_eq!(exit.to_string(), "browser exited with status 7: boom");
        let silent_exit = BrowserError::Exit {
            code: Some(2),
            stderr: String::new(),
        };
        assert_eq!(silent_exit.to_string(), "browser exited with status 2");
        let signalled = BrowserError::Exit {
            code: None,
            stderr: String::new(),
        };
        assert_eq!(
            signalled.to_string(),
            "browser terminated without an exit status"
        );
        let spawn = BrowserError::Spawn(std::io::Error::from_raw_os_error(2));
        assert!(spawn.to_string().starts_with("failed to launch browser:"));
        assert!(std::error::Error::source(&spawn).is_some());
        assert_eq!(
            BrowserError::Protocol("bad target".into()).to_string(),
            "browser DevTools protocol error: bad target"
        );
        assert_eq!(
            BrowserError::Script("Error: boom".into()).to_string(),
            "browser page script failed: Error: boom"
        );
    }

    #[test]
    fn launch_args_include_containment_filters_budget_and_url() {
        let args = build_launch_args(
            12_345,
            Path::new("/tmp/tessik-profile"),
            "http://127.0.0.1:4444/token/",
            false,
        );
        let args: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                "--headless",
                "--disable-gpu",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-sync",
                "--disable-extensions",
                "--no-first-run",
                "--no-default-browser-check",
                "--mute-audio",
                "--hide-scrollbars",
                "--disable-dev-shm-usage",
                "--user-data-dir=/tmp/tessik-profile",
                "--virtual-time-budget=12345",
                "--dump-dom",
                "http://127.0.0.1:4444/token/",
            ]
        );

        let with_no_sandbox = build_launch_args(
            1_000,
            Path::new("/tmp/other-profile"),
            "data:text/html,<pre></pre>",
            true,
        );
        let with_no_sandbox: Vec<String> = with_no_sandbox
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(with_no_sandbox.contains(&"--no-sandbox".to_string()));
        assert!(with_no_sandbox.contains(&"--virtual-time-budget=1000".to_string()));
        assert_eq!(
            with_no_sandbox.last().map(String::as_str),
            Some("data:text/html,<pre></pre>")
        );
    }

    #[test]
    fn cdp_launch_args_use_remote_debugging_and_never_virtual_time() {
        let args = build_cdp_launch_args(Path::new("/tmp/cdp-profile"), false);
        let args: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"--headless".to_string()));
        assert!(args.contains(&"--remote-debugging-port=0".to_string()));
        assert!(args.contains(&"--user-data-dir=/tmp/cdp-profile".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("about:blank"));
        assert!(
            !args
                .iter()
                .any(|arg| arg.starts_with("--virtual-time-budget"))
        );
        assert!(!args.contains(&"--dump-dom".to_string()));
        assert!(!args.contains(&"--no-sandbox".to_string()));

        let with_no_sandbox = build_cdp_launch_args(Path::new("/tmp/other"), true);
        let with_no_sandbox: Vec<String> = with_no_sandbox
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(with_no_sandbox.contains(&"--no-sandbox".to_string()));
        assert!(
            !with_no_sandbox
                .iter()
                .any(|arg| arg.starts_with("--virtual-time-budget"))
        );
        assert!(!with_no_sandbox.contains(&"--dump-dom".to_string()));
    }

    #[test]
    fn no_sandbox_is_only_enabled_by_explicit_env_or_root() {
        assert!(should_disable_sandbox(Some("1"), false));
        assert!(should_disable_sandbox(None, true));
        assert!(!should_disable_sandbox(None, false));
        assert!(!should_disable_sandbox(Some("0"), false));
        assert!(!should_disable_sandbox(Some("true"), false));
        assert!(should_disable_sandbox(Some("true"), true));
        assert!(!should_disable_sandbox(Some(""), false));
    }

    #[test]
    fn env_override_browser_is_used_without_path_scan() {
        let custom = Path::new("/custom/chrome");
        let path_candidate = Path::new("/isolated/bin").join("chromium");
        let chosen = discover_browser_with(
            Some("/custom/chrome"),
            Some(OsStr::new("/isolated/bin")),
            &|candidate| candidate == custom || candidate == path_candidate.as_path(),
        )
        .unwrap();
        assert_eq!(chosen, PathBuf::from("/custom/chrome"));
    }

    #[test]
    fn unusable_env_override_fails_closed_and_lists_candidate() {
        let missing = Path::new("/missing/chrome");
        let path_candidate = Path::new("/isolated/bin").join("chromium");
        let error = discover_browser_with(
            Some("/missing/chrome"),
            Some(OsStr::new("/isolated/bin")),
            &|candidate| candidate == path_candidate.as_path(),
        )
        .unwrap_err();
        match error {
            BrowserError::Unavailable(message) => {
                assert!(message.contains(missing.to_string_lossy().as_ref()));
                assert!(!message.contains(path_candidate.to_string_lossy().as_ref()));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn path_scan_prefers_declared_browser_names_and_path_order() {
        let path = std::env::join_paths(["/isolated/first", "/isolated/second"]).unwrap();
        let first_google = Path::new("/isolated/first").join("google-chrome");
        let second_chromium = Path::new("/isolated/second").join("chromium");
        let found = discover_browser_with(None, Some(path.as_os_str()), &|candidate| {
            candidate == first_google.as_path() || candidate == second_chromium.as_path()
        })
        .unwrap();
        assert_eq!(found, second_chromium);

        let first_chrome = Path::new("/isolated/first").join("chrome");
        let second_chrome = Path::new("/isolated/second").join("chrome");
        let found = discover_browser_with(None, Some(path.as_os_str()), &|candidate| {
            candidate == first_chrome.as_path() || candidate == second_chrome.as_path()
        })
        .unwrap();
        assert_eq!(found, first_chrome);
    }

    #[test]
    fn empty_env_override_falls_back_to_path() {
        let expected = Path::new("/isolated/bin").join("chromium");
        let found =
            discover_browser_with(Some(""), Some(OsStr::new("/isolated/bin")), &|candidate| {
                candidate == expected.as_path()
            })
            .unwrap();
        assert_eq!(found, expected);
    }

    #[test]
    fn missing_browser_lists_tried_candidates_without_cache_paths() {
        let error =
            discover_browser_with(None, Some(OsStr::new("/isolated/bin")), &|_| false).unwrap_err();
        let BrowserError::Unavailable(message) = error else {
            panic!("unexpected error: {error:?}");
        };
        for name in [
            "chromium",
            "chromium-browser",
            "google-chrome",
            "google-chrome-stable",
            "chrome",
        ] {
            let candidate = Path::new("/isolated/bin").join(name);
            assert!(
                message.contains(candidate.to_string_lossy().as_ref()),
                "missing candidate {candidate:?} in {message}"
            );
        }
        assert!(!message.contains(".cache"));
        assert!(!message.contains("puppeteer"));
        assert!(!message.contains("playwright"));
    }

    #[cfg(unix)]
    #[test]
    fn discovery_skips_non_executable_path_entries() {
        let dir = tempfile::tempdir().unwrap();
        let non_executable = dir.path().join("chromium");
        std::fs::write(&non_executable, "not executable").unwrap();
        let expected = dir.path().join("google-chrome");
        std::fs::write(&expected, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&expected).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&expected, permissions).unwrap();
        }
        let found =
            discover_browser_with(None, Some(dir.path().as_os_str()), &is_usable_browser).unwrap();
        assert_eq!(found, expected);
    }

    #[cfg(unix)]
    fn write_mock_browser(body: &str) -> (tempfile::TempDir, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("mock-browser");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write mock browser");
        let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).expect("chmod mock browser");
        (directory, path)
    }

    #[cfg(unix)]
    #[test]
    fn dump_dom_returns_dom_and_cleans_user_data_dir() {
        let (_script_directory, browser) = write_mock_browser(
            r#"dir=""
for arg in "$@"; do
  case "$arg" in
    --user-data-dir=*) dir="${arg#--user-data-dir=}" ;;
  esac
done
mkdir -p "$dir"
: > "$dir/profile-marker"
printf '<pre id="tessik-containment-report">%s</pre>' "$dir""#,
        );
        let options = BrowserOptions {
            virtual_time_ms: 1_000,
            timeout: Duration::from_secs(5),
        };
        let dom = dump_dom_with_browser(&browser, "data:text/html,test", &options).unwrap();
        let profile = extract_report(&dom).unwrap();
        assert!(profile.ends_with("profile"));
        assert!(
            !Path::new(&profile).exists(),
            "profile directory was not cleaned"
        );
    }

    #[cfg(unix)]
    #[test]
    fn dump_dom_reports_nonzero_exit_with_bounded_stderr() {
        let (_script_directory, browser) = write_mock_browser(
            r#"i=0
while [ "$i" -lt 3000 ]; do
  printf 'x' >&2
  i=$((i + 1))
done
printf 'TAIL-MARKER' >&2
exit 9"#,
        );
        let options = BrowserOptions {
            virtual_time_ms: 1_000,
            timeout: Duration::from_secs(5),
        };
        let error = dump_dom_with_browser(&browser, "data:text/html,test", &options).unwrap_err();
        let BrowserError::Exit { code, stderr } = error else {
            panic!("unexpected error: {error:?}");
        };
        assert_eq!(code, Some(9));
        assert!(stderr.starts_with("xxx"));
        assert!(stderr.ends_with("... [truncated]"));
        assert!(!stderr.contains("TAIL-MARKER"));
        assert!(stderr.chars().count() < 3000);
        let display = BrowserError::Exit {
            code: Some(9),
            stderr,
        }
        .to_string();
        assert!(display.starts_with("browser exited with status 9: "));
        assert!(!display.contains("TAIL-MARKER"));
    }

    #[cfg(unix)]
    #[test]
    fn dump_dom_kills_browser_after_wall_timeout() {
        let (_script_directory, browser) = write_mock_browser("exec sleep 30");
        let options = BrowserOptions {
            virtual_time_ms: 1_000,
            timeout: Duration::from_millis(150),
        };
        let started = std::time::Instant::now();
        let error = dump_dom_with_browser(&browser, "data:text/html,test", &options).unwrap_err();
        assert!(
            matches!(error, BrowserError::TimedOut),
            "unexpected error: {error:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn dumping_with_missing_browser_binary_returns_spawn_error() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing-browser");
        let error =
            dump_dom_with_browser(&missing, "data:text/html,test", &BrowserOptions::default())
                .unwrap_err();
        assert!(
            matches!(error, BrowserError::Spawn(_)),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn extract_report_requires_report_element() {
        assert!(matches!(
            extract_report("<html><body>no report</body></html>"),
            Err(BrowserError::MissingReport)
        ));
        assert!(matches!(
            extract_report(r#"<pre id="other">x</pre>"#),
            Err(BrowserError::MissingReport)
        ));
        assert!(matches!(
            extract_report(r#"<pre id="tessik-containment-report">x"#),
            Err(BrowserError::MissingReport)
        ));
    }

    #[test]
    fn devtools_active_port_parses_first_nonempty_line() {
        assert_eq!(
            parse_devtools_active_port("49222\n/devtools/browser/abc\n"),
            Some(49222)
        );
        assert_eq!(parse_devtools_active_port("\n 9222 \n"), Some(9222));
        assert_eq!(parse_devtools_active_port("0\n"), None);
        assert_eq!(parse_devtools_active_port("not-a-port\n"), None);
        assert_eq!(parse_devtools_active_port(""), None);
    }

    #[test]
    fn page_target_selection_requires_page_with_websocket_url() {
        let targets = serde_json::json!([
            {
                "id": "a",
                "type": "service_worker",
                "webSocketDebuggerUrl": "ws://127.0.0.1:1/devtools/worker/a"
            },
            {
                "id": "b",
                "type": "page",
                "webSocketDebuggerUrl": "ws://127.0.0.1:1/devtools/page/b"
            },
            {
                "id": "c",
                "type": "page",
                "webSocketDebuggerUrl": "ws://127.0.0.1:1/devtools/page/c"
            }
        ])
        .to_string();
        assert_eq!(
            select_page_websocket_url(&targets).unwrap(),
            "ws://127.0.0.1:1/devtools/page/b"
        );

        let no_page = serde_json::json!([
            {
                "id": "a",
                "type": "service_worker",
                "webSocketDebuggerUrl": "ws://127.0.0.1:1/devtools/worker/a"
            }
        ])
        .to_string();
        assert!(matches!(
            select_page_websocket_url(&no_page),
            Err(BrowserError::Protocol(_))
        ));
        let missing_url = serde_json::json!([{"id": "b", "type": "page"}]).to_string();
        assert!(matches!(
            select_page_websocket_url(&missing_url),
            Err(BrowserError::Protocol(_))
        ));
        assert!(matches!(
            select_page_websocket_url("not json"),
            Err(BrowserError::Protocol(_))
        ));
    }

    #[test]
    fn ws_url_parser_accepts_loopback_paths_and_rejects_non_ws() {
        assert_eq!(
            parse_ws_url("ws://127.0.0.1:9222/devtools/page/ABC").unwrap(),
            (
                "127.0.0.1".to_string(),
                9222,
                "/devtools/page/ABC".to_string()
            )
        );
        assert_eq!(
            parse_ws_url("ws://localhost:4321/devtools/browser/x").unwrap(),
            (
                "localhost".to_string(),
                4321,
                "/devtools/browser/x".to_string()
            )
        );
        assert!(parse_ws_url("http://127.0.0.1:9222/devtools/page/ABC").is_err());
        assert!(parse_ws_url("ws://127.0.0.1/devtools/page/ABC").is_err());
        assert!(parse_ws_url("ws://127.0.0.1:0/devtools/page/ABC").is_err());
    }

    #[test]
    fn http_response_parser_reads_status_and_content_length_body() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}";
        assert_eq!(parse_http_response(raw).unwrap(), "{\"ok\":true}");
        let not_found = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n";
        assert!(matches!(
            parse_http_response(not_found),
            Err(BrowserError::Protocol(_))
        ));
        let truncated = b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\nshort";
        assert!(matches!(
            parse_http_response(truncated),
            Err(BrowserError::Protocol(_))
        ));
    }

    #[test]
    fn cdp_evaluate_response_extracts_report_script_errors_and_missing_reports() {
        let report = serde_json::json!({
            "id": 3,
            "result": {"result": {"type": "string", "value": "{\"done\":true}"}}
        });
        assert_eq!(
            parse_cdp_evaluate_response(&report).unwrap(),
            "{\"done\":true}"
        );

        let empty = serde_json::json!({
            "id": 3,
            "result": {"result": {"type": "string", "value": ""}}
        });
        assert!(matches!(
            parse_cdp_evaluate_response(&empty),
            Err(BrowserError::MissingReport)
        ));

        let undefined = serde_json::json!({
            "id": 3,
            "result": {"result": {"type": "undefined"}}
        });
        assert!(matches!(
            parse_cdp_evaluate_response(&undefined),
            Err(BrowserError::MissingReport)
        ));

        let description = format!("Error: boom {}\n    at SECRET-STACK", "y".repeat(4000));
        let exception = serde_json::json!({
            "id": 3,
            "result": {
                "result": {"type": "object"},
                "exceptionDetails": {
                    "text": "Uncaught",
                    "exception": {"description": description}
                }
            }
        });
        let error = parse_cdp_evaluate_response(&exception).unwrap_err();
        let BrowserError::Script(detail) = error else {
            panic!("unexpected error: {error:?}");
        };
        assert!(detail.starts_with("Error: boom"));
        assert!(detail.ends_with("... [truncated]"));
        assert!(!detail.contains("SECRET-STACK"));
        assert!(detail.chars().count() <= MAX_STDERR_CHARS + "... [truncated]".chars().count());

        let rejected = serde_json::json!({
            "id": 3,
            "error": {"code": -32000, "message": "command failed"}
        });
        assert!(matches!(
            parse_cdp_evaluate_response(&rejected),
            Err(BrowserError::Protocol(_))
        ));
    }

    #[cfg(unix)]
    #[derive(Clone)]
    enum MockEvaluate {
        Report(String),
        DelayedReport(String, Duration),
        ScriptException(String),
        Hang,
    }

    #[cfg(unix)]
    struct MockCdpServer {
        http_port: u16,
        stop: Arc<AtomicBool>,
        threads: Vec<std::thread::JoinHandle<()>>,
        commands: Arc<Mutex<Vec<serde_json::Value>>>,
    }

    #[cfg(unix)]
    impl MockCdpServer {
        fn start(mode: MockEvaluate) -> Self {
            use std::net::TcpListener;
            let http_listener = TcpListener::bind("127.0.0.1:0").expect("bind http mock");
            http_listener
                .set_nonblocking(true)
                .expect("nonblocking http mock");
            let http_port = http_listener.local_addr().expect("http addr").port();
            let ws_listener = TcpListener::bind("127.0.0.1:0").expect("bind ws mock");
            ws_listener
                .set_nonblocking(true)
                .expect("nonblocking ws mock");
            let ws_port = ws_listener.local_addr().expect("ws addr").port();
            let stop = Arc::new(AtomicBool::new(false));
            let commands = Arc::new(Mutex::new(Vec::new()));

            let http_stop = Arc::clone(&stop);
            let body = serde_json::json!([
                {
                    "id": "worker",
                    "type": "service_worker",
                    "url": "about:blank",
                    "webSocketDebuggerUrl": format!(
                        "ws://127.0.0.1:{ws_port}/devtools/worker/MOCK"
                    )
                },
                {
                    "id": "page",
                    "type": "page",
                    "url": "about:blank",
                    "webSocketDebuggerUrl": format!(
                        "ws://127.0.0.1:{ws_port}/devtools/page/MOCK"
                    )
                }
            ])
            .to_string();
            let http_thread = std::thread::spawn(move || {
                while !http_stop.load(Ordering::SeqCst) {
                    match http_listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut request = [0u8; 1024];
                            let _ = stream.read(&mut request);
                            let response = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });

            let ws_stop = Arc::clone(&stop);
            let ws_commands = Arc::clone(&commands);
            let ws_thread = std::thread::spawn(move || {
                while !ws_stop.load(Ordering::SeqCst) {
                    match ws_listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut socket = match tungstenite::accept(stream) {
                                Ok(socket) => socket,
                                Err(_) => continue,
                            };
                            while !ws_stop.load(Ordering::SeqCst) {
                                let message = match socket.read() {
                                    Ok(Message::Text(text)) => text,
                                    Ok(Message::Close(_)) => break,
                                    Ok(_) => continue,
                                    Err(_) => break,
                                };
                                let value: serde_json::Value =
                                    match serde_json::from_str(message.as_str()) {
                                        Ok(value) => value,
                                        Err(_) => break,
                                    };
                                ws_commands
                                    .lock()
                                    .expect("commands lock")
                                    .push(value.clone());
                                let id =
                                    value.get("id").cloned().unwrap_or(serde_json::Value::Null);
                                let method = value
                                    .get("method")
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or("");
                                let response = match method {
                                    "Page.enable" => serde_json::json!({"id": id, "result": {}}),
                                    "Page.navigate" => {
                                        let event = serde_json::json!({
                                            "method": "Page.loadEventFired",
                                            "params": {"timestamp": 1.0}
                                        });
                                        let _ = socket.send(Message::text(event.to_string()));
                                        serde_json::json!({
                                            "id": id,
                                            "result": {"frameId": "MOCK-FRAME"}
                                        })
                                    }
                                    "Runtime.evaluate" => match &mode {
                                        MockEvaluate::Report(report) => serde_json::json!({
                                            "id": id,
                                            "result": {
                                                "result": {"type": "string", "value": report}
                                            }
                                        }),
                                        MockEvaluate::DelayedReport(report, delay) => {
                                            std::thread::sleep(*delay);
                                            serde_json::json!({
                                                "id": id,
                                                "result": {
                                                    "result": {"type": "string", "value": report}
                                                }
                                            })
                                        }
                                        MockEvaluate::ScriptException(description) => {
                                            serde_json::json!({
                                                "id": id,
                                                "result": {
                                                    "result": {"type": "object"},
                                                    "exceptionDetails": {
                                                        "text": "Uncaught",
                                                        "exception": {"description": description}
                                                    }
                                                }
                                            })
                                        }
                                        MockEvaluate::Hang => {
                                            while !ws_stop.load(Ordering::SeqCst) {
                                                std::thread::sleep(Duration::from_millis(5));
                                            }
                                            break;
                                        }
                                    },
                                    _ => serde_json::json!({"id": id, "result": {}}),
                                };
                                if socket.send(Message::text(response.to_string())).is_err() {
                                    break;
                                }
                                if method == "Runtime.evaluate" {
                                    break;
                                }
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });

            Self {
                http_port,
                stop,
                threads: vec![http_thread, ws_thread],
                commands,
            }
        }

        fn command(&self, method: &str) -> Option<serde_json::Value> {
            self.commands
                .lock()
                .expect("commands lock")
                .iter()
                .find(|command| {
                    command.get("method").and_then(serde_json::Value::as_str) == Some(method)
                })
                .cloned()
        }
    }

    #[cfg(unix)]
    impl Drop for MockCdpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            for handle in self.threads.drain(..) {
                let _ = handle.join();
            }
        }
    }

    #[cfg(unix)]
    struct MockBrowser {
        _script_dir: tempfile::TempDir,
        _marker_dir: tempfile::TempDir,
        browser: PathBuf,
        pid_file: PathBuf,
        profile_file: PathBuf,
    }

    #[cfg(unix)]
    fn mock_cdp_browser(port: u16) -> MockBrowser {
        use std::os::unix::fs::PermissionsExt;
        let script_dir = tempfile::tempdir().expect("script tempdir");
        let marker_dir = tempfile::tempdir().expect("marker tempdir");
        let browser = script_dir.path().join("mock-cdp-browser");
        let pid_file = marker_dir.path().join("pid");
        let profile_file = marker_dir.path().join("profile");
        let script = format!(
            r#"#!/bin/sh
dir=""
for arg in "$@"; do
  case "$arg" in
    --user-data-dir=*) dir="${{arg#--user-data-dir=}}" ;;
  esac
done
mkdir -p "$dir"
printf '%s' "$$" > '{pid_file}'
printf '%s' "$dir" > '{profile_file}'
printf '%s\n/devtools/browser/MOCK\n' '{port}' > "$dir/DevToolsActivePort"
exec sleep 30
"#,
            port = port,
            pid_file = pid_file.display(),
            profile_file = profile_file.display(),
        );
        std::fs::write(&browser, script).expect("write mock browser");
        let mut permissions = std::fs::metadata(&browser).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&browser, permissions).expect("chmod mock browser");
        MockBrowser {
            _script_dir: script_dir,
            _marker_dir: marker_dir,
            browser,
            pid_file,
            profile_file,
        }
    }

    #[cfg(unix)]
    fn assert_mock_browser_cleaned_up(fixture: &MockBrowser) {
        let profile = std::fs::read_to_string(&fixture.profile_file).expect("profile marker");
        assert!(
            !Path::new(profile.trim()).exists(),
            "profile directory was not cleaned"
        );
        #[cfg(target_os = "linux")]
        {
            let pid = std::fs::read_to_string(&fixture.pid_file).expect("pid marker");
            let pid = pid.trim();
            assert!(!pid.is_empty(), "mock browser pid marker is empty");
            assert!(
                !Path::new("/proc").join(pid).exists(),
                "mock browser process {pid} was not killed and reaped"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn load_containment_report_returns_cdp_report_and_cleans_up() {
        let server = MockCdpServer::start(MockEvaluate::Report(r#"{"ok":true}"#.into()));
        let fixture = mock_cdp_browser(server.http_port);
        let options = BrowserOptions {
            virtual_time_ms: 1_000,
            timeout: Duration::from_secs(5),
        };
        let report = load_containment_report_with_browser(
            &fixture.browser,
            "http://127.0.0.1:4444/card-token/",
            &options,
        )
        .unwrap();
        assert_eq!(report, r#"{"ok":true}"#);

        let navigate = server.command("Page.navigate").expect("navigate command");
        assert_eq!(
            navigate
                .pointer("/params/url")
                .and_then(serde_json::Value::as_str),
            Some("http://127.0.0.1:4444/card-token/")
        );
        let evaluate = server
            .command("Runtime.evaluate")
            .expect("evaluate command");
        assert_eq!(
            evaluate
                .pointer("/params/awaitPromise")
                .and_then(serde_json::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            evaluate
                .pointer("/params/returnByValue")
                .and_then(serde_json::Value::as_bool),
            Some(true)
        );
        let expression = evaluate
            .pointer("/params/expression")
            .and_then(serde_json::Value::as_str)
            .expect("evaluate expression");
        assert!(expression.contains("tessikContainmentDone"));
        assert!(expression.contains("tessik-containment-report"));
        assert!(expression.contains("__tessikContainmentReport"));
        assert_mock_browser_cleaned_up(&fixture);
    }

    #[cfg(unix)]
    #[test]
    fn load_containment_report_waits_for_delayed_cdp_reply() {
        let server = MockCdpServer::start(MockEvaluate::DelayedReport(
            r#"{"markers":16}"#.into(),
            Duration::from_millis(200),
        ));
        let fixture = mock_cdp_browser(server.http_port);
        let options = BrowserOptions {
            virtual_time_ms: 1_000,
            timeout: Duration::from_secs(5),
        };
        let started = Instant::now();
        let report =
            load_containment_report_with_browser(&fixture.browser, "data:text/html,test", &options)
                .unwrap();
        assert_eq!(report, r#"{"markers":16}"#);
        assert!(
            started.elapsed() >= Duration::from_millis(180),
            "returned before the delayed CDP reply: {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn load_containment_report_reports_missing_report_when_done_has_no_report() {
        let server = MockCdpServer::start(MockEvaluate::Report(String::new()));
        let fixture = mock_cdp_browser(server.http_port);
        let options = BrowserOptions {
            virtual_time_ms: 1_000,
            timeout: Duration::from_secs(5),
        };
        let error =
            load_containment_report_with_browser(&fixture.browser, "data:text/html,test", &options)
                .unwrap_err();
        assert!(
            matches!(error, BrowserError::MissingReport),
            "unexpected error: {error:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn load_containment_report_sanitizes_page_script_exception() {
        let description = format!(
            "Error: boom {}\n    at http://127.0.0.1:4444/SECRET-TOKEN/page.js",
            "z".repeat(4000)
        );
        let server = MockCdpServer::start(MockEvaluate::ScriptException(description));
        let fixture = mock_cdp_browser(server.http_port);
        let options = BrowserOptions {
            virtual_time_ms: 1_000,
            timeout: Duration::from_secs(5),
        };
        let error =
            load_containment_report_with_browser(&fixture.browser, "data:text/html,test", &options)
                .unwrap_err();
        let BrowserError::Script(detail) = error else {
            panic!("unexpected error: {error:?}");
        };
        assert!(detail.starts_with("Error: boom"), "detail: {detail}");
        assert!(detail.ends_with("... [truncated]"), "detail: {detail}");
        assert!(!detail.contains("SECRET-TOKEN"));
        assert!(detail.chars().count() <= MAX_STDERR_CHARS + "... [truncated]".chars().count());
    }

    #[cfg(unix)]
    #[test]
    fn load_containment_report_times_out_when_done_never_set_and_cleans_up() {
        let server = MockCdpServer::start(MockEvaluate::Hang);
        let fixture = mock_cdp_browser(server.http_port);
        let options = BrowserOptions {
            virtual_time_ms: 1_000,
            timeout: Duration::from_millis(250),
        };
        let started = Instant::now();
        let error =
            load_containment_report_with_browser(&fixture.browser, "data:text/html,test", &options)
                .unwrap_err();
        assert!(
            matches!(error, BrowserError::TimedOut),
            "unexpected error: {error:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_mock_browser_cleaned_up(&fixture);
    }

    #[cfg(unix)]
    #[test]
    fn load_containment_report_reports_browser_exit_before_devtools_port() {
        let (_script_directory, browser) =
            write_mock_browser("printf 'cdp-start-failed' >&2\nexit 4");
        let options = BrowserOptions {
            virtual_time_ms: 1_000,
            timeout: Duration::from_secs(5),
        };
        let error = load_containment_report_with_browser(&browser, "data:text/html,test", &options)
            .unwrap_err();
        let BrowserError::Exit { code, stderr } = error else {
            panic!("unexpected error: {error:?}");
        };
        assert_eq!(code, Some(4));
        assert!(stderr.contains("cdp-start-failed"));
    }

    #[test]
    fn loading_with_missing_browser_binary_returns_spawn_error() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing-browser");
        let error = load_containment_report_with_browser(
            &missing,
            "data:text/html,test",
            &BrowserOptions::default(),
        )
        .unwrap_err();
        assert!(
            matches!(error, BrowserError::Spawn(_)),
            "unexpected error: {error:?}"
        );
    }
}
