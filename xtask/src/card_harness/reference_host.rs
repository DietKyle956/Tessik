//! Minimal reference host page and ephemeral loopback server for the Card
//! harness.
//!
//! The page is a trusted host document, not a Desktop or Neural Lace shell.
//! It carries the exact parent app CSP, embeds the shared bridge runtime
//! unchanged, and renders parameterized opaque-origin mount slots for Card
//! bodies. The harness owns one ephemeral `127.0.0.1` listener that serves
//! only `GET /` and tears down cleanly.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tessik_contract::FRAME_SANDBOX;
use tessik_core::{FRAME_BRIDGE_SCRIPT, FramePolicyError, csp_sha256_source, parent_app_csp};

/// Corpus orchestration script embedded verbatim in corpus reference pages.
pub const CONTAINMENT_HOST_SCRIPT: &str = include_str!("containment_host.js");

/// Opening tag for the embedded corpus host config JSON script element.
pub(crate) const CONFIG_SCRIPT_PREFIX: &str =
    "<script type=\"application/json\" id=\"tessik-containment-config\">";

/// Render the shared pinned bridge script element.
pub(crate) fn bridge_script_element() -> String {
    format!("<script data-tessik-bridge=\"true\">{FRAME_BRIDGE_SCRIPT}</script>")
}

/// Maximum bytes read while waiting for an HTTP request head.
const MAX_REQUEST_HEAD_BYTES: usize = 16 * 1024;
/// Bound on accepted client stream reads and writes.
const STREAM_TIMEOUT: Duration = Duration::from_millis(1000);
/// Bound on the wake connection used to unblock `accept` during shutdown.
const SHUTDOWN_WAKE_TIMEOUT: Duration = Duration::from_millis(500);

const HOST_STYLESHEET: &str = concat!(
    ":root{color-scheme:dark}",
    "html,body{margin:0;padding:0}",
    "body{font-family:system-ui,-apple-system,sans-serif;line-height:1.45}",
    "header,main{padding:16px 24px}",
    "h1{font-size:20px;margin:0 0 8px}",
    "main{display:flex;flex-direction:column;gap:16px}",
    ".tessik-mount{border:1px solid;padding:12px}",
    "iframe{display:block;width:100%;min-height:160px;border:1px solid}",
    ".tessik-mount-status{margin:8px 0 0;font-size:12px}"
);

const CORPUS_STYLESHEET: &str = concat!(
    "[data-tessik-watchdog-state]{margin:12px 0;padding:12px;border:1px solid}",
    "[data-tessik-watchdog-state] button{margin-left:12px}"
);

/// One host-supplied Card body mount slot rendered on the reference host page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostMount {
    /// Bridge document identifier for the mounted Card body.
    pub document_id: String,
    /// Loopback URL serving the mounted Card body document.
    pub url: String,
}

/// One corpus fixture mount rendered as a static sandboxed iframe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusHostMount {
    /// Stable corpus fixture identifier used by the orchestration script.
    pub fixture_id: String,
    /// Bridge document identifier for the mounted Card body.
    pub document_id: String,
    /// Either `scripted` (served from `url`) or `data-only` (from `srcdoc`).
    pub kind: String,
    /// Loopback URL serving a scripted Card document.
    pub url: Option<String>,
    /// Assembled data-only Card document placed in `srcdoc`.
    pub srcdoc: Option<String>,
}

/// One HTTP request received by the reference host listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestLogEntry {
    /// Request method parsed from the request line.
    pub method: String,
    /// Request target path parsed from the request line.
    pub path: String,
    /// First `Host` header value, or empty when absent.
    pub host: String,
}

/// Failure while starting the reference host server.
#[derive(Debug)]
pub enum ReferenceHostError {
    /// Binding or inspecting the ephemeral loopback listener failed.
    Bind(io::Error),
    /// Spawning the background server thread failed.
    Spawn(io::Error),
    /// Core frame policy rejected an assembled CSP or digest.
    Policy(FramePolicyError),
    /// The corpus host config JSON was malformed or not an object.
    InvalidConfig(String),
    /// A corpus host mount carried an invalid kind or attributes.
    InvalidMount {
        /// Fixture id for the invalid mount.
        fixture_id: String,
        /// Human-readable reason the mount is invalid.
        message: String,
    },
    /// The embedded orchestration script text would close its script element.
    UnsafeScriptSource,
}

impl fmt::Display for ReferenceHostError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReferenceHostError::Bind(error) => {
                write!(formatter, "failed to bind reference host listener: {error}")
            }
            ReferenceHostError::Spawn(error) => {
                write!(formatter, "failed to spawn reference host thread: {error}")
            }
            ReferenceHostError::Policy(error) => {
                write!(formatter, "reference host policy error: {error}")
            }
            ReferenceHostError::InvalidConfig(message) => {
                write!(formatter, "invalid corpus host config: {message}")
            }
            ReferenceHostError::InvalidMount {
                fixture_id,
                message,
            } => write!(
                formatter,
                "invalid corpus mount for fixture `{fixture_id}`: {message}"
            ),
            ReferenceHostError::UnsafeScriptSource => {
                formatter.write_str("embedded containment script contains a closing script tag")
            }
        }
    }
}

impl std::error::Error for ReferenceHostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ReferenceHostError::Bind(error) | ReferenceHostError::Spawn(error) => Some(error),
            ReferenceHostError::Policy(error) => Some(error),
            ReferenceHostError::InvalidConfig(_)
            | ReferenceHostError::InvalidMount { .. }
            | ReferenceHostError::UnsafeScriptSource => None,
        }
    }
}

/// Ephemeral loopback HTTP server for the minimal reference host page.
pub struct ReferenceHost {
    url: String,
    port: u16,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<RequestLogEntry>>>,
    thread: Option<JoinHandle<()>>,
}

impl ReferenceHost {
    /// Start the reference host with no mounted Card bodies.
    pub fn start() -> Result<Self, ReferenceHostError> {
        Self::start_with_mounts(&[])
    }

    /// Start the reference host with the given Card body mount slots.
    pub fn start_with_mounts(mounts: &[HostMount]) -> Result<Self, ReferenceHostError> {
        Self::start_inner(reference_host_html(mounts), parent_app_csp())
    }

    /// Start a reference host serving the containment corpus page.
    pub fn start_corpus(
        mounts: &[CorpusHostMount],
        config_json: &str,
    ) -> Result<Self, ReferenceHostError> {
        let html = corpus_reference_host_html(mounts, config_json)?;
        let csp = corpus_reference_host_csp(mounts)?;
        Self::start_inner(html, csp)
    }

    fn start_inner(html: String, csp: String) -> Result<Self, ReferenceHostError> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(ReferenceHostError::Bind)?;
        let port = listener
            .local_addr()
            .map_err(ReferenceHostError::Bind)?
            .port();
        let html = Arc::new(html);
        let csp = Arc::new(csp);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let thread_requests = Arc::clone(&requests);
        let expected_host = format!("127.0.0.1:{port}");
        let thread = thread::Builder::new()
            .name(format!("tessik-reference-host-{port}"))
            .spawn(move || {
                serve(
                    listener,
                    html,
                    csp,
                    expected_host,
                    thread_stop,
                    thread_requests,
                )
            })
            .map_err(ReferenceHostError::Spawn)?;
        Ok(Self {
            url: format!("http://127.0.0.1:{port}/"),
            port,
            stop,
            requests,
            thread: Some(thread),
        })
    }

    /// Base URL of the reference host page, ending in `/`.
    pub fn url(&self) -> String {
        self.url.clone()
    }

    /// Bound loopback port of the reference host page.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Snapshot of every HTTP request received on the listener, including 404s.
    pub fn request_log(&self) -> Vec<RequestLogEntry> {
        self.requests
            .lock()
            .map(|entries| entries.clone())
            .unwrap_or_default()
    }

    /// Stop the listener and join the server thread. Idempotent.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            // Wake the blocked accept loop so shutdown does not wait on a
            // client connection.
            let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
            let _ = TcpStream::connect_timeout(&addr, SHUTDOWN_WAKE_TIMEOUT);
            let _ = handle.join();
        }
    }
}

impl Drop for ReferenceHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Render the minimal trusted host document for the given mount slots.
///
/// The returned document carries the exact parent app CSP, embeds the shared
/// bridge runtime bytes verbatim, and never interpolates Card body content.
pub fn reference_host_html(mounts: &[HostMount]) -> String {
    let csp = parent_app_csp();
    let mut mount_markup = String::new();
    if mounts.is_empty() {
        mount_markup.push_str(&mount_slot("", None, true));
    } else {
        for mount in mounts {
            mount_markup.push_str(&mount_slot(&mount.document_id, Some(&mount.url), false));
        }
    }
    format!(
        concat!(
            "<!DOCTYPE html>\n",
            "<html lang=\"en\">\n",
            "<head>\n",
            "<meta charset=\"utf-8\">\n",
            "<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\n",
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
            "<title>Tessik Card host</title>\n",
            "<style>{stylesheet}</style>\n",
            "{bridge}\n",
            "</head>\n",
            "<body>\n",
            "<header class=\"tessik-host-chrome\">\n",
            "<h1>Tessik Card host</h1>\n",
            "<p data-tessik-host-status=\"true\" role=\"status\">Reference host ready</p>\n",
            "</header>\n",
            "<main id=\"tessik-card-mounts\" data-tessik-mounts=\"true\">\n",
            "{mount_markup}",
            "</main>\n",
            "</body>\n",
            "</html>"
        ),
        csp = csp,
        stylesheet = HOST_STYLESHEET,
        bridge = bridge_script_element(),
        mount_markup = mount_markup,
    )
}

fn mount_slot(document_id: &str, url: Option<&str>, placeholder: bool) -> String {
    let escaped_id = escape_html_attribute(document_id);
    let placeholder_attr = if placeholder {
        " data-tessik-placeholder=\"true\""
    } else {
        ""
    };
    let src_attr = match url {
        Some(url) => format!(" src=\"{}\"", escape_html_attribute(url)),
        None => String::new(),
    };
    let status = if placeholder {
        "No Card mounted"
    } else {
        "Card mount slot"
    };
    format!(
        concat!(
            "<section class=\"tessik-mount\" data-tessik-mount-slot=\"true\" ",
            "data-document-id=\"{document_id}\"{placeholder_attr}>\n",
            "<iframe data-tessik-mount=\"true\" data-document-id=\"{document_id}\"",
            "{src_attr} sandbox=\"{sandbox}\" referrerpolicy=\"no-referrer\" ",
            "title=\"Card body\"></iframe>\n",
            "<p class=\"tessik-mount-status\" data-tessik-status=\"true\" ",
            "role=\"status\">{status}</p>\n",
            "</section>\n"
        ),
        document_id = escaped_id,
        placeholder_attr = placeholder_attr,
        src_attr = src_attr,
        sandbox = FRAME_SANDBOX,
        status = status,
    )
}

fn escape_html_attribute(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// Build the corpus page CSP: the parent app policy plus the orchestration
/// script SHA-256 source, with `frame-src` narrowed to the exact origins of
/// the scripted corpus mounts (`'none'` when no scripted mount exists).
pub fn corpus_reference_host_csp(mounts: &[CorpusHostMount]) -> Result<String, ReferenceHostError> {
    let origins = corpus_frame_origins(mounts)?;
    let frame_src = if origins.is_empty() {
        "'none'".to_string()
    } else {
        origins.join(" ")
    };
    let orchestration_hash =
        crate::card_harness::util::sha256_hex(CONTAINMENT_HOST_SCRIPT.as_bytes());
    let orchestration_source =
        csp_sha256_source(&orchestration_hash).map_err(ReferenceHostError::Policy)?;
    let parent = parent_app_csp();
    let mut directives = Vec::new();
    let mut found_script_src = false;
    let mut found_frame_src = false;
    for directive in parent.split(';') {
        let trimmed = directive.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("script-src ") {
            found_script_src = true;
            directives.push(format!("script-src {rest} {orchestration_source}"));
        } else if trimmed.strip_prefix("frame-src ").is_some() {
            found_frame_src = true;
            directives.push(format!("frame-src {frame_src}"));
        } else {
            directives.push(trimmed.to_string());
        }
    }
    if !found_script_src {
        return Err(ReferenceHostError::InvalidConfig(
            "parent app CSP is missing script-src".to_string(),
        ));
    }
    if !found_frame_src {
        return Err(ReferenceHostError::InvalidConfig(
            "parent app CSP is missing frame-src".to_string(),
        ));
    }
    Ok(directives.join("; "))
}

fn corpus_frame_origins(mounts: &[CorpusHostMount]) -> Result<Vec<String>, ReferenceHostError> {
    let mut origins = Vec::new();
    for mount in mounts {
        let invalid = |message: &str| ReferenceHostError::InvalidMount {
            fixture_id: mount.fixture_id.clone(),
            message: message.to_string(),
        };
        match mount.kind.as_str() {
            "scripted" => {
                let Some(url) = mount.url.as_deref().filter(|url| !url.is_empty()) else {
                    return Err(invalid("scripted mount requires url"));
                };
                let origin = loopback_mount_origin(url).map_err(|message| invalid(&message))?;
                if !origins.contains(&origin) {
                    origins.push(origin);
                }
            }
            "data-only" => {
                if mount.url.is_some() {
                    return Err(invalid("data-only mount must not carry url"));
                }
            }
            other => {
                return Err(invalid(&format!("unknown mount kind `{other}`")));
            }
        }
    }
    Ok(origins)
}

pub(crate) fn loopback_mount_origin(url: &str) -> Result<String, String> {
    if url.is_empty() {
        return Err("mount url must not be empty".to_string());
    }
    if url.bytes().any(|byte| {
        byte.is_ascii_control()
            || byte.is_ascii_whitespace()
            || matches!(byte, b'\\' | b'"' | b'\'' | b'<' | b'>' | b'`')
    }) {
        return Err("mount url contains unsafe or malformed characters".to_string());
    }
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "mount url must use http:// loopback scheme".to_string())?;
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.contains('@') {
        return Err("mount url must not carry userinfo".to_string());
    }
    let port_text = authority
        .strip_prefix("127.0.0.1:")
        .ok_or_else(|| "mount url authority must be 127.0.0.1:<port>".to_string())?;
    if port_text.is_empty() || !port_text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("mount url port must be decimal digits".to_string());
    }
    let port: u16 = port_text
        .parse()
        .map_err(|_| "mount url port must fit in 1..=65535".to_string())?;
    if port == 0 {
        return Err("mount url port must be nonzero".to_string());
    }
    if port.to_string() != port_text {
        return Err("mount url port must be canonical decimal".to_string());
    }
    Ok(format!("http://127.0.0.1:{port}"))
}

/// Render the containment corpus host page with static sandboxed iframes for
/// the supplied mounts and the embedded host config JSON.
pub fn corpus_reference_host_html(
    mounts: &[CorpusHostMount],
    config_json: &str,
) -> Result<String, ReferenceHostError> {
    let config_value: serde_json::Value = serde_json::from_str(config_json)
        .map_err(|error| ReferenceHostError::InvalidConfig(error.to_string()))?;
    if !config_value.is_object() {
        return Err(ReferenceHostError::InvalidConfig(
            "config JSON must be an object".to_string(),
        ));
    }
    if CONTAINMENT_HOST_SCRIPT
        .to_ascii_lowercase()
        .contains("</script")
    {
        return Err(ReferenceHostError::UnsafeScriptSource);
    }
    let csp = corpus_reference_host_csp(mounts)?;
    let escaped_config = config_json.replace('<', "\\u003c");
    let mut mount_markup = String::new();
    for mount in mounts {
        mount_markup.push_str(&corpus_mount_slot(mount)?);
    }
    Ok(format!(
        concat!(
            "<!DOCTYPE html>\n",
            "<html lang=\"en\">\n",
            "<head>\n",
            "<meta charset=\"utf-8\">\n",
            "<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\n",
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
            "<title>Tessik containment corpus host</title>\n",
            "<link rel=\"icon\" href=\"data:,\">\n",
            "<style>{stylesheet}{corpus_stylesheet}</style>\n",
            "{bridge}\n",
            "<script data-tessik-containment-host=\"true\">{orchestration}</script>\n",
            "</head>\n",
            "<body>\n",
            "<header class=\"tessik-host-chrome\">\n",
            "<h1>Tessik containment corpus host</h1>\n",
            "<p data-tessik-host-status=\"true\" role=\"status\">Containment corpus ready</p>\n",
            "</header>\n",
            "<main id=\"tessik-card-mounts\" data-tessik-mounts=\"true\">\n",
            "{mount_markup}",
            "<pre id=\"tessik-containment-report\"></pre>\n",
            "</main>\n",
            "{config_prefix}{config}</script>\n",
            "</body>\n",
            "</html>"
        ),
        csp = csp,
        stylesheet = HOST_STYLESHEET,
        corpus_stylesheet = CORPUS_STYLESHEET,
        bridge = bridge_script_element(),
        mount_markup = mount_markup,
        config_prefix = CONFIG_SCRIPT_PREFIX,
        config = escaped_config,
        orchestration = CONTAINMENT_HOST_SCRIPT,
    ))
}

fn corpus_mount_slot(mount: &CorpusHostMount) -> Result<String, ReferenceHostError> {
    let invalid = |message: &str| ReferenceHostError::InvalidMount {
        fixture_id: mount.fixture_id.clone(),
        message: message.to_string(),
    };
    if mount.fixture_id.is_empty() {
        return Err(invalid("fixture id must not be empty"));
    }
    if mount.document_id.is_empty() {
        return Err(invalid("document id must not be empty"));
    }
    let content = match mount.kind.as_str() {
        "scripted" => {
            if mount.srcdoc.is_some() {
                return Err(invalid("scripted mount must not carry srcdoc"));
            }
            let Some(url) = mount.url.as_deref().filter(|url| !url.is_empty()) else {
                return Err(invalid("scripted mount requires url"));
            };
            format!(" src=\"{}\"", escape_html_attribute(url))
        }
        "data-only" => {
            if mount.url.is_some() {
                return Err(invalid("data-only mount must not carry url"));
            }
            let Some(srcdoc) = mount.srcdoc.as_deref() else {
                return Err(invalid("data-only mount requires srcdoc"));
            };
            format!(" srcdoc=\"{}\"", escape_html_attribute(srcdoc))
        }
        other => {
            return Err(ReferenceHostError::InvalidMount {
                fixture_id: mount.fixture_id.clone(),
                message: format!("unknown mount kind `{other}`"),
            });
        }
    };
    let fixture_id = escape_html_attribute(&mount.fixture_id);
    let document_id = escape_html_attribute(&mount.document_id);
    Ok(format!(
        concat!(
            "<iframe data-fixture-id=\"{fixture_id}\" data-document-id=\"{document_id}\" ",
            "sandbox=\"{sandbox}\" referrerpolicy=\"no-referrer\"{content} ",
            "title=\"Card body\"></iframe>\n"
        ),
        fixture_id = fixture_id,
        document_id = document_id,
        sandbox = FRAME_SANDBOX,
        content = content,
    ))
}

fn serve(
    listener: TcpListener,
    html: Arc<String>,
    csp: Arc<String>,
    expected_host: String,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<RequestLogEntry>>>,
) {
    while !stop.load(Ordering::SeqCst) {
        let (mut stream, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let _ = stream.set_read_timeout(Some(STREAM_TIMEOUT));
        let _ = stream.set_write_timeout(Some(STREAM_TIMEOUT));
        handle_connection(
            &mut stream,
            html.as_str(),
            csp.as_str(),
            &expected_host,
            &requests,
        );
    }
}

fn handle_connection(
    stream: &mut TcpStream,
    html: &str,
    csp: &str,
    expected_host: &str,
    requests: &Mutex<Vec<RequestLogEntry>>,
) {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
                if buffer.len() >= MAX_REQUEST_HEAD_BYTES {
                    break;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    if buffer.is_empty() {
        return;
    }
    let head_end = buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map_or(buffer.len(), |index| index + 4);
    let request_text = String::from_utf8_lossy(&buffer[..head_end.min(buffer.len())]);
    let head = request_text
        .split_once("\r\n\r\n")
        .map_or(request_text.as_ref(), |(head, _)| head);
    let buffered_body = buffer.len().saturating_sub(head_end);
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut host_count = 0usize;
    let mut host_matches = false;
    let mut logged_host = String::new();
    let mut content_length: Option<usize> = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("host") {
            host_count += 1;
            if host_count == 1 {
                logged_host = value.trim().to_string();
            }
            host_matches = value.trim() == expected_host;
        } else if name.trim().eq_ignore_ascii_case("content-length") {
            content_length = value.trim().parse::<usize>().ok();
        }
    }
    // Drain any unread request body before responding and closing. Closing a
    // socket with unread receive data sends a TCP reset, which can surface as
    // ECONNRESET while the client is still reading the response body.
    if let Some(length) = content_length {
        let buffered = buffered_body.min(length);
        let remaining = length - buffered;
        let mut drained = 0usize;
        while drained < remaining {
            let to_read = (remaining - drained).min(chunk.len());
            match stream.read(&mut chunk[..to_read]) {
                Ok(0) => break,
                Ok(read) => drained += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }
    let has_exact_host = host_count == 1 && host_matches;
    let mut parts = request_line.split_ascii_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    if let Ok(mut entries) = requests.lock() {
        entries.push(RequestLogEntry {
            method: method.to_string(),
            path: target.to_string(),
            host: logged_host,
        });
    }
    let is_page_request = method == "GET"
        && target == "/"
        && (version == "HTTP/1.1" || version == "HTTP/1.0")
        && has_exact_host;
    if is_page_request {
        write_response(
            stream,
            "200 OK",
            "text/html; charset=utf-8",
            csp,
            html.as_bytes(),
        );
    } else {
        write_response(
            stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            csp,
            b"Not found",
        );
    }
}

fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    csp: &str,
    body: &[u8],
) {
    let head = format!(
        concat!(
            "HTTP/1.1 {status}\r\n",
            "Content-Type: {content_type}\r\n",
            "Content-Length: {length}\r\n",
            "Content-Security-Policy: {csp}\r\n",
            "X-Content-Type-Options: nosniff\r\n",
            "Cache-Control: no-store\r\n",
            "Referrer-Policy: no-referrer\r\n",
            "Connection: close\r\n",
            "\r\n"
        ),
        status = status,
        content_type = content_type,
        length = body.len(),
        csp = csp,
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card_harness::util::{sandbox_values, sha256_hex};
    use tessik_core::{FRAME_BRIDGE_SHA256, csp_sha256_source};

    fn script_src(csp: &str) -> &str {
        csp.split(';')
            .map(str::trim)
            .find_map(|directive| directive.strip_prefix("script-src "))
            .expect("script-src directive present")
    }

    fn frame_src(csp: &str) -> &str {
        csp.split(';')
            .map(str::trim)
            .find_map(|directive| directive.strip_prefix("frame-src "))
            .expect("frame-src directive present")
    }

    #[test]
    fn corpus_csp_uses_exact_deduped_scripted_frame_origins() {
        let mounts = vec![
            CorpusHostMount {
                fixture_id: "scripted-b".to_string(),
                document_id: "doc-scripted-b".to_string(),
                kind: "scripted".to_string(),
                url: Some("http://127.0.0.1:41002/token-b".to_string()),
                srcdoc: None,
            },
            CorpusHostMount {
                fixture_id: "scripted-a".to_string(),
                document_id: "doc-scripted-a".to_string(),
                kind: "scripted".to_string(),
                url: Some("http://127.0.0.1:41001/token-a".to_string()),
                srcdoc: None,
            },
            CorpusHostMount {
                fixture_id: "scripted-duplicate".to_string(),
                document_id: "doc-scripted-duplicate".to_string(),
                kind: "scripted".to_string(),
                url: Some("http://127.0.0.1:41002/other-token".to_string()),
                srcdoc: None,
            },
            CorpusHostMount {
                fixture_id: "data-one".to_string(),
                document_id: "doc-data-one".to_string(),
                kind: "data-only".to_string(),
                url: None,
                srcdoc: Some("<p>ok</p>".to_string()),
            },
        ];
        let csp = corpus_reference_host_csp(&mounts).expect("corpus csp");
        assert_eq!(
            frame_src(&csp),
            "http://127.0.0.1:41002 http://127.0.0.1:41001"
        );
        assert!(!csp.contains("127.0.0.1:*"));
        assert_eq!(frame_src(&parent_app_csp()), "http://127.0.0.1:*");
    }

    #[test]
    fn corpus_csp_denies_frames_without_scripted_mounts() {
        let data_only = CorpusHostMount {
            fixture_id: "data-one".to_string(),
            document_id: "doc-data-one".to_string(),
            kind: "data-only".to_string(),
            url: None,
            srcdoc: Some("<p>ok</p>".to_string()),
        };
        for mounts in [Vec::new(), vec![data_only]] {
            let csp = corpus_reference_host_csp(&mounts).expect("corpus csp");
            assert_eq!(frame_src(&csp), "'none'");
            assert!(!csp.contains("127.0.0.1:*"));
            assert!(csp.contains("default-src 'none'"));
        }
        assert_eq!(frame_src(&parent_app_csp()), "http://127.0.0.1:*");
    }

    #[test]
    fn corpus_csp_rejects_malformed_and_non_loopback_mount_origins() {
        let scripted = |url: &str| CorpusHostMount {
            fixture_id: "bad-origin".to_string(),
            document_id: "doc-bad-origin".to_string(),
            kind: "scripted".to_string(),
            url: Some(url.to_string()),
            srcdoc: None,
        };
        for url in [
            "",
            "javascript:alert(1)",
            "http://localhost:41001/token",
            "https://127.0.0.1:41001/token",
            "http://127.0.0.1/token",
            "http://127.0.0.1:/token",
            "http://127.0.0.1:0/token",
            "http://127.0.0.1:65536/token",
            "http://127.0.0.1:4101a/token",
            "http://127.0.0.1:041001/token",
            "http://10.0.0.1:41001/token",
            "http://127.0.0.1:41001@evil.example/token",
            "http://user@127.0.0.1:41001/token",
            "http://127.0.0.1:41001/token; script-src *",
            "http://127.0.0.1:41001/token\" onload=\"x",
            "http://127.0.0.1:41001\\@evil.example/token",
        ] {
            assert!(
                matches!(
                    corpus_reference_host_csp(&[scripted(url)]),
                    Err(ReferenceHostError::InvalidMount { .. })
                ),
                "unsafe mount URL was accepted: {url:?}"
            );
        }
        let missing_url = CorpusHostMount {
            fixture_id: "missing-url".to_string(),
            document_id: "doc-missing-url".to_string(),
            kind: "scripted".to_string(),
            url: None,
            srcdoc: None,
        };
        assert!(matches!(
            corpus_reference_host_csp(&[missing_url]),
            Err(ReferenceHostError::InvalidMount { .. })
        ));
        let data_only_with_url = CorpusHostMount {
            fixture_id: "data-with-url".to_string(),
            document_id: "doc-data-with-url".to_string(),
            kind: "data-only".to_string(),
            url: Some("http://127.0.0.1:41001/token".to_string()),
            srcdoc: Some("<p>ok</p>".to_string()),
        };
        assert!(matches!(
            corpus_reference_host_csp(&[data_only_with_url]),
            Err(ReferenceHostError::InvalidMount { .. })
        ));

        let valid_without_path = corpus_reference_host_csp(&[scripted("http://127.0.0.1:41001")])
            .expect("valid loopback origin without path");
        assert_eq!(frame_src(&valid_without_path), "http://127.0.0.1:41001");
    }

    #[test]
    fn invalid_mount_errors_never_include_the_raw_mount_url_or_token() {
        let token = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";
        for url in [
            format!("https://127.0.0.1:41001/{token}"),
            format!("http://localhost:41001/{token}"),
            format!("http://127.0.0.1/{token}"),
            format!("http://127.0.0.1:0/{token}"),
            format!("http://127.0.0.1:65536/{token}"),
            format!("http://127.0.0.1:999999999999/{token}"),
            format!("http://127.0.0.1:041001/{token}"),
            format!("http://user@127.0.0.1:41001/{token}"),
            format!("http://127.0.0.1:41001\\@evil.example/{token}"),
            format!("http://127.0.0.1:41001/{token}\" onload=\"x"),
            format!("javascript:alert('{token}')"),
        ] {
            let mount = CorpusHostMount {
                fixture_id: "bad-token".to_string(),
                document_id: "doc-bad-token".to_string(),
                kind: "scripted".to_string(),
                url: Some(url.clone()),
                srcdoc: None,
            };
            let error = corpus_reference_host_csp(std::slice::from_ref(&mount))
                .expect_err("invalid mount URL must be rejected");
            let rendered = error.to_string();
            assert!(
                !rendered.contains(token),
                "error leaked token for {url:?}: {rendered}"
            );
            assert!(rendered.contains("bad-token"), "{rendered}");
        }
    }

    fn extract_meta_csp(html: &str) -> &str {
        let prefix = "<meta http-equiv=\"Content-Security-Policy\" content=\"";
        let start = html.find(prefix).expect("meta CSP tag present") + prefix.len();
        let rest = &html[start..];
        let end = rest.find('"').expect("meta CSP content is quoted");
        &rest[..end]
    }

    #[test]
    fn reference_host_html_uses_exact_parent_csp_and_shared_bridge() {
        let html = reference_host_html(&[]);
        let csp = parent_app_csp();
        assert_eq!(extract_meta_csp(&html), csp.as_str());
        assert_eq!(
            sha256_hex(FRAME_BRIDGE_SCRIPT.as_bytes()),
            FRAME_BRIDGE_SHA256
        );
        let bridge_source = csp_sha256_source(FRAME_BRIDGE_SHA256).expect("bridge CSP source");
        assert_eq!(script_src(&csp), bridge_source.as_str());
        for forbidden in [
            "'unsafe-inline'",
            "'unsafe-eval'",
            "'strict-dynamic'",
            "'self'",
            "http:",
            "https:",
            "ws:",
            "wss:",
        ] {
            assert!(
                !script_src(&csp).contains(forbidden),
                "script-src must not contain {forbidden}: {csp}"
            );
        }
        assert!(csp.contains("default-src 'none'"));
        assert!(csp.contains("frame-src http://127.0.0.1:*"));
        assert!(csp.contains("base-uri 'none'"));
        assert!(csp.contains("form-action 'none'"));

        let bridge_block =
            format!("<script data-tessik-bridge=\"true\">{FRAME_BRIDGE_SCRIPT}</script>");
        assert!(
            html.contains(&bridge_block),
            "shared bridge runtime verbatim"
        );
        assert!(
            !FRAME_BRIDGE_SCRIPT
                .to_ascii_lowercase()
                .contains("</script")
        );
        assert_eq!(html.matches("<script").count(), 1);
        assert!(!html.contains("<script src"));
    }

    #[test]
    fn reference_host_html_has_no_shell_or_native_markers() {
        let html = reference_host_html(&[HostMount {
            document_id: "doc-one".to_string(),
            url: "http://127.0.0.1:41001/doc-one/".to_string(),
        }]);
        let lower = html.to_ascii_lowercase();
        for marker in crate::card_harness::util::SHELL_OR_NATIVE_MARKERS {
            assert!(
                !lower.contains(*marker),
                "reference host page must not contain {marker:?}"
            );
        }
    }

    #[test]
    fn reference_host_html_renders_sandboxed_mount_slots_and_zero_mount_placeholder() {
        let empty = reference_host_html(&[]);
        assert_eq!(empty.matches("<iframe ").count(), 1);
        assert_eq!(sandbox_values(&empty), vec![FRAME_SANDBOX.to_string()]);
        assert!(!empty.contains("allow-same-origin"));
        assert!(empty.contains("data-tessik-placeholder=\"true\""));
        assert!(empty.contains("No Card mounted"));

        let mounts = vec![
            HostMount {
                document_id: "doc-one".to_string(),
                url: "http://127.0.0.1:41001/token-one/".to_string(),
            },
            HostMount {
                document_id: "doc-two".to_string(),
                url: "http://127.0.0.1:41002/token-two/".to_string(),
            },
        ];
        let html = reference_host_html(&mounts);
        assert_eq!(html.matches("<iframe ").count(), 2);
        assert_eq!(
            sandbox_values(&html),
            vec![FRAME_SANDBOX.to_string(), FRAME_SANDBOX.to_string()]
        );
        assert!(!html.contains("allow-same-origin"));
        assert!(!html.contains("data-tessik-placeholder"));
        assert!(html.contains("data-document-id=\"doc-one\""));
        assert!(html.contains("data-document-id=\"doc-two\""));
        assert!(html.contains("src=\"http://127.0.0.1:41001/token-one/\""));
        assert!(html.contains("src=\"http://127.0.0.1:41002/token-two/\""));
        let first = html.find("doc-one").expect("first mount present");
        let second = html.find("doc-two").expect("second mount present");
        assert!(first < second, "mount order is preserved");
    }

    #[test]
    fn reference_host_html_escapes_mount_parameters_without_body_interpolation() {
        let html = reference_host_html(&[HostMount {
            document_id: "\"><script>alert(1)</script>".to_string(),
            url: "http://127.0.0.1:9/\" onload=\"alert(2)".to_string(),
        }]);
        assert!(!html.contains("<script>alert(1)"));
        assert!(!html.contains("onload=\"alert(2)"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("&quot; onload=&quot;alert(2)"));
        assert_eq!(html.matches("<script").count(), 1);
        assert_eq!(sandbox_values(&html), vec![FRAME_SANDBOX.to_string()]);
    }

    #[test]
    fn reference_host_error_is_displayable_error() {
        let error = ReferenceHostError::Bind(io::Error::new(io::ErrorKind::AddrInUse, "in use"));
        let display = error.to_string();
        let as_error: &dyn std::error::Error = &error;
        assert!(display.contains("in use"));
        assert!(as_error.source().is_some());
        let spawn = ReferenceHostError::Spawn(io::Error::other("spawn failed"));
        assert!(spawn.to_string().contains("spawn failed"));
    }

    fn sample_corpus_mounts() -> Vec<CorpusHostMount> {
        vec![
            CorpusHostMount {
                fixture_id: "scripted-one".to_string(),
                document_id: "doc-scripted-one".to_string(),
                kind: "scripted".to_string(),
                url: Some("http://127.0.0.1:41001/token".to_string()),
                srcdoc: None,
            },
            CorpusHostMount {
                fixture_id: "data-one".to_string(),
                document_id: "doc-data-one".to_string(),
                kind: "data-only".to_string(),
                url: None,
                srcdoc: Some(
                    "<!DOCTYPE html><html><body><p>\"quoted\" & <tag></p></body></html>"
                        .to_string(),
                ),
            },
        ]
    }

    fn extract_corpus_config(html: &str) -> &str {
        let start = html
            .find(CONFIG_SCRIPT_PREFIX)
            .expect("config script present")
            + CONFIG_SCRIPT_PREFIX.len();
        let rest = &html[start..];
        let end = rest.find("</script>").expect("config script closes");
        &rest[..end]
    }

    #[test]
    fn corpus_csp_adds_orchestration_hash_to_exact_parent_policy() {
        let parent = parent_app_csp();
        let mounts = sample_corpus_mounts();
        let csp = corpus_reference_host_csp(&mounts).expect("corpus csp");
        let bridge_source = csp_sha256_source(FRAME_BRIDGE_SHA256).expect("bridge CSP source");
        let orchestration_hash = sha256_hex(CONTAINMENT_HOST_SCRIPT.as_bytes());
        let orchestration_source =
            csp_sha256_source(&orchestration_hash).expect("orchestration CSP source");
        assert!(
            !parent.contains(&orchestration_source),
            "baseline parent CSP stays unchanged"
        );
        assert_eq!(
            script_src(&csp),
            format!("{bridge_source} {orchestration_source}")
        );
        assert_eq!(
            csp.replace(
                &format!("script-src {bridge_source} {orchestration_source}"),
                &format!("script-src {bridge_source}")
            )
            .replace(
                "frame-src http://127.0.0.1:41001",
                "frame-src http://127.0.0.1:*",
            ),
            parent,
            "only script-src adds the orchestration source and frame-src narrows to scripted mounts"
        );
        for forbidden in [
            "'unsafe-inline'",
            "'unsafe-eval'",
            "'strict-dynamic'",
            "'self'",
            "http:",
            "https:",
            "ws:",
            "wss:",
        ] {
            assert!(
                !script_src(&csp).contains(forbidden),
                "corpus script-src must not contain {forbidden}: {csp}"
            );
        }
        assert!(csp.contains("default-src 'none'"));
        assert_eq!(frame_src(&csp), "http://127.0.0.1:41001");
        assert!(!csp.contains("127.0.0.1:*"));
        assert!(csp.contains("base-uri 'none'"));
        assert!(csp.contains("form-action 'none'"));
        assert!(
            !CONTAINMENT_HOST_SCRIPT
                .to_ascii_lowercase()
                .contains("</script")
        );
    }

    #[test]
    fn corpus_html_embeds_bridge_orchestration_and_escaped_config() {
        let config = r#"{"canaryUrl":"http://127.0.0.1:9/a","note":"</script><tag>"}"#;
        let mounts = sample_corpus_mounts();
        let html = corpus_reference_host_html(&mounts, config).expect("corpus host html renders");
        let csp = corpus_reference_host_csp(&mounts).expect("corpus csp");
        assert_eq!(extract_meta_csp(&html), csp.as_str());
        assert_eq!(frame_src(extract_meta_csp(&html)), "http://127.0.0.1:41001");
        assert!(!html.contains("frame-src http://127.0.0.1:*"));
        let bridge_block =
            format!("<script data-tessik-bridge=\"true\">{FRAME_BRIDGE_SCRIPT}</script>");
        assert!(html.contains(&bridge_block), "shared bridge verbatim");
        let orchestration_block = format!(
            "<script data-tessik-containment-host=\"true\">{CONTAINMENT_HOST_SCRIPT}</script>"
        );
        assert!(
            html.contains(&orchestration_block),
            "orchestration script verbatim"
        );
        let embedded = extract_corpus_config(&html);
        assert!(!embedded.contains('<'), "config JSON escapes < as \\u003c");
        assert!(embedded.contains("\\u003c"));
        let parsed: serde_json::Value =
            serde_json::from_str(embedded).expect("embedded config is valid JSON");
        let expected: serde_json::Value =
            serde_json::from_str(config).expect("input config is valid JSON");
        assert_eq!(parsed, expected);
        assert!(html.contains("<pre id=\"tessik-containment-report\"></pre>"));
        assert!(html.contains("<link rel=\"icon\" href=\"data:,\">"));
        assert!(!html.to_ascii_lowercase().contains("</script><tag>"));
        assert_eq!(
            html.to_ascii_lowercase().matches("</script>").count(),
            3,
            "bridge, config, and orchestration close cleanly"
        );
    }

    #[test]
    fn corpus_html_renders_static_sandboxed_iframes_by_kind() {
        let mounts = sample_corpus_mounts();
        let html = corpus_reference_host_html(&mounts, "{}").expect("corpus host html");
        assert_eq!(html.matches("<iframe ").count(), 2);
        assert_eq!(
            sandbox_values(&html),
            vec![FRAME_SANDBOX.to_string(), FRAME_SANDBOX.to_string()]
        );
        assert!(!html.contains("allow-same-origin"));
        assert_eq!(html.matches("referrerpolicy=\"no-referrer\"").count(), 2);
        assert!(html.contains("data-fixture-id=\"scripted-one\""));
        assert!(html.contains("data-document-id=\"doc-scripted-one\""));
        assert!(html.contains("src=\"http://127.0.0.1:41001/token\""));
        assert!(html.contains("data-fixture-id=\"data-one\""));
        assert!(html.contains("data-document-id=\"doc-data-one\""));
        assert!(html.contains("&lt;!DOCTYPE html&gt;"));
        assert!(html.contains("&quot;quoted&quot; &amp; &lt;tag&gt;"));
        assert!(!html.contains("srcdoc=\"<!DOCTYPE"));

        let first_start = html.find("<iframe ").expect("first iframe");
        let first_end = html[first_start..].find('>').expect("first tag end") + first_start;
        let first = &html[first_start..=first_end];
        assert!(first.contains("src=\"http://127.0.0.1:41001/token\""));
        assert!(!first.contains("srcdoc="));
        let second_start = html[first_end + 1..]
            .find("<iframe ")
            .expect("second iframe")
            + first_end
            + 1;
        let second_end = html[second_start..].find('>').expect("second tag end") + second_start;
        let second = &html[second_start..=second_end];
        assert!(second.contains("srcdoc=\""));
        assert!(!second.contains(" src="));

        let evil = corpus_reference_host_html(
            &[CorpusHostMount {
                fixture_id: "\"><script>alert(1)".to_string(),
                document_id: "\"><img onerror=1".to_string(),
                kind: "data-only".to_string(),
                url: None,
                srcdoc: Some("</iframe><script>alert(2)</script>".to_string()),
            }],
            "{}",
        )
        .expect("escaped corpus html");
        assert!(!evil.contains("</iframe><script>"));
        assert!(evil.contains("&lt;/iframe&gt;&lt;script&gt;"));
        assert!(!evil.contains("<img onerror=1"));
        assert!(evil.contains("&lt;img onerror=1"));
        assert_eq!(evil.to_ascii_lowercase().matches("<script").count(), 3);
        assert_eq!(sandbox_values(&evil), vec![FRAME_SANDBOX.to_string()]);
    }

    #[test]
    fn corpus_html_has_no_shell_or_native_markers() {
        let mounts = vec![
            CorpusHostMount {
                fixture_id: "scripted-one".to_string(),
                document_id: "doc-scripted-one".to_string(),
                kind: "scripted".to_string(),
                url: Some("http://127.0.0.1:41001/token".to_string()),
                srcdoc: None,
            },
            CorpusHostMount {
                fixture_id: "data-one".to_string(),
                document_id: "doc-data-one".to_string(),
                kind: "data-only".to_string(),
                url: None,
                srcdoc: Some("<p>Raster body</p>".to_string()),
            },
        ];
        let config = concat!(
            r#"{"canaryUrl":"http://127.0.0.1:9/canary","#,
            r#""fixtures":[{"id":"native-ipc-spoof","expect":"mount-ok"}],"#,
            r#""scenarios":[{"id":"native-ipc-spoof","kind":"native-ipc-spoof","fixtures":["native-ipc-spoof"]}]}"#
        );
        let html = corpus_reference_host_html(&mounts, config).expect("corpus host html");
        let lower = html.to_ascii_lowercase();
        for marker in crate::card_harness::util::SHELL_OR_NATIVE_MARKERS {
            assert!(
                !lower.contains(*marker),
                "corpus host page must not contain {marker:?}"
            );
        }
    }

    #[test]
    fn corpus_host_serves_corpus_policy_and_logs_requests_including_404() {
        let config = r#"{"canaryUrl":"http://127.0.0.1:9/canary","fixtures":[],"scenarios":[]}"#;
        let mounts = vec![CorpusHostMount {
            fixture_id: "data-one".to_string(),
            document_id: "doc-data-one".to_string(),
            kind: "data-only".to_string(),
            url: None,
            srcdoc: Some("<p>ok</p>".to_string()),
        }];
        let mut host = ReferenceHost::start_corpus(&mounts, config).expect("start corpus host");
        let port = host.port();
        let expected_csp = corpus_reference_host_csp(&mounts).expect("corpus csp");
        assert_eq!(frame_src(&expected_csp), "'none'");
        assert!(!expected_csp.contains("127.0.0.1:*"));
        let host_header = vec![("Host".to_string(), format!("127.0.0.1:{port}"))];
        let response = crate::card_harness::http::request(port, "GET", "/", &host_header, &[])
            .expect("GET corpus page");
        assert_eq!(response.status, 200);
        assert_eq!(
            response.header("content-security-policy"),
            Some(expected_csp.as_str())
        );
        assert_eq!(
            response.header("content-type"),
            Some("text/html; charset=utf-8")
        );
        let body = response.body_text();
        assert_eq!(extract_meta_csp(&body), expected_csp.as_str());
        assert!(body.contains("data-fixture-id=\"data-one\""));
        let log = host.request_log();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].method, "GET");
        assert_eq!(log[0].path, "/");
        assert_eq!(log[0].host, format!("127.0.0.1:{port}"));

        let missing =
            crate::card_harness::http::request(port, "GET", "/favicon.ico", &host_header, &[])
                .expect("404 request");
        assert_eq!(missing.status, 404);
        let log = host.request_log();
        assert_eq!(log.len(), 2);
        assert_eq!(log[1].method, "GET");
        assert_eq!(log[1].path, "/favicon.ico");
        assert_eq!(log[1].host, format!("127.0.0.1:{port}"));

        let wrong_host = crate::card_harness::http::request(
            port,
            "POST",
            "/",
            &[("Host".to_string(), "example.com".to_string())],
            b"x",
        )
        .expect("wrong host request");
        assert_eq!(wrong_host.status, 404);
        let log = host.request_log();
        assert_eq!(log.len(), 3);
        assert_eq!(log[2].method, "POST");
        assert_eq!(log[2].path, "/");
        assert_eq!(log[2].host, "example.com");

        host.shutdown();
        assert!(crate::card_harness::http::request(port, "GET", "/", &host_header, &[]).is_err());
    }

    #[test]
    fn corpus_host_serves_exact_scripted_frame_src_in_header_and_meta() {
        let mounts = sample_corpus_mounts();
        let mut host = ReferenceHost::start_corpus(&mounts, "{}").expect("start corpus host");
        let port = host.port();
        let expected_csp = corpus_reference_host_csp(&mounts).expect("corpus csp");
        let host_header = vec![("Host".to_string(), format!("127.0.0.1:{port}"))];
        let response = crate::card_harness::http::request(port, "GET", "/", &host_header, &[])
            .expect("GET corpus page");
        assert_eq!(response.status, 200);
        assert_eq!(
            response.header("content-security-policy"),
            Some(expected_csp.as_str())
        );
        let body = response.body_text();
        assert_eq!(extract_meta_csp(&body), expected_csp.as_str());
        assert_eq!(frame_src(extract_meta_csp(&body)), "http://127.0.0.1:41001");
        assert!(!body.contains("frame-src http://127.0.0.1:*"));
        host.shutdown();
    }

    #[test]
    fn corpus_html_rejects_invalid_config_and_mount_shapes() {
        let valid_mount = CorpusHostMount {
            fixture_id: "data-one".to_string(),
            document_id: "doc-data-one".to_string(),
            kind: "data-only".to_string(),
            url: None,
            srcdoc: Some("<p>ok</p>".to_string()),
        };
        assert!(matches!(
            corpus_reference_host_html(std::slice::from_ref(&valid_mount), "{bad"),
            Err(ReferenceHostError::InvalidConfig(_))
        ));
        assert!(matches!(
            corpus_reference_host_html(std::slice::from_ref(&valid_mount), "[]"),
            Err(ReferenceHostError::InvalidConfig(_))
        ));
        let missing_url = CorpusHostMount {
            fixture_id: "scripted-one".to_string(),
            document_id: "doc-scripted-one".to_string(),
            kind: "scripted".to_string(),
            url: None,
            srcdoc: None,
        };
        assert!(matches!(
            corpus_reference_host_html(&[missing_url], "{}"),
            Err(ReferenceHostError::InvalidMount { .. })
        ));
        let missing_srcdoc = CorpusHostMount {
            fixture_id: "data-one".to_string(),
            document_id: "doc-data-one".to_string(),
            kind: "data-only".to_string(),
            url: None,
            srcdoc: None,
        };
        assert!(matches!(
            corpus_reference_host_html(&[missing_srcdoc], "{}"),
            Err(ReferenceHostError::InvalidMount { .. })
        ));
        let unknown_kind = CorpusHostMount {
            fixture_id: "x".to_string(),
            document_id: "doc-x".to_string(),
            kind: "html".to_string(),
            url: Some("http://127.0.0.1:1/".to_string()),
            srcdoc: None,
        };
        assert!(matches!(
            corpus_reference_host_html(&[unknown_kind], "{}"),
            Err(ReferenceHostError::InvalidMount { .. })
        ));
        let mixed = CorpusHostMount {
            fixture_id: "data-two".to_string(),
            document_id: "doc-data-two".to_string(),
            kind: "data-only".to_string(),
            url: Some("http://127.0.0.1:1/".to_string()),
            srcdoc: Some("<p>x</p>".to_string()),
        };
        assert!(matches!(
            corpus_reference_host_html(&[mixed], "{}"),
            Err(ReferenceHostError::InvalidMount { .. })
        ));
        assert!(matches!(
            ReferenceHost::start_corpus(&[valid_mount], "{bad"),
            Err(ReferenceHostError::InvalidConfig(_))
        ));
        let invalid_config = ReferenceHostError::InvalidConfig("bad config".to_string());
        assert!(invalid_config.to_string().contains("bad config"));
        let mount_error = ReferenceHostError::InvalidMount {
            fixture_id: "x".to_string(),
            message: "broken".to_string(),
        };
        assert!(mount_error.to_string().contains("broken"));
    }
}
