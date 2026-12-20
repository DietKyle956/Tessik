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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tessik_contract::FRAME_SANDBOX;
use tessik_core::{FRAME_BRIDGE_SCRIPT, parent_app_csp};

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

/// One host-supplied Card body mount slot rendered on the reference host page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostMount {
    /// Bridge document identifier for the mounted Card body.
    pub document_id: String,
    /// Loopback URL serving the mounted Card body document.
    pub url: String,
}

/// Failure while starting the reference host server.
#[derive(Debug)]
pub enum ReferenceHostError {
    /// Binding or inspecting the ephemeral loopback listener failed.
    Bind(io::Error),
    /// Spawning the background server thread failed.
    Spawn(io::Error),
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
        }
    }
}

impl std::error::Error for ReferenceHostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ReferenceHostError::Bind(error) | ReferenceHostError::Spawn(error) => Some(error),
        }
    }
}

/// Ephemeral loopback HTTP server for the minimal reference host page.
pub struct ReferenceHost {
    url: String,
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ReferenceHost {
    /// Start the reference host with no mounted Card bodies.
    pub fn start() -> Result<Self, ReferenceHostError> {
        Self::start_with_mounts(&[])
    }

    /// Start the reference host with the given Card body mount slots.
    pub fn start_with_mounts(mounts: &[HostMount]) -> Result<Self, ReferenceHostError> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(ReferenceHostError::Bind)?;
        let port = listener
            .local_addr()
            .map_err(ReferenceHostError::Bind)?
            .port();
        let html = Arc::new(reference_host_html(mounts));
        let csp = Arc::new(parent_app_csp());
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let expected_host = format!("127.0.0.1:{port}");
        let thread = thread::Builder::new()
            .name(format!("tessik-reference-host-{port}"))
            .spawn(move || serve(listener, html, csp, expected_host, thread_stop))
            .map_err(ReferenceHostError::Spawn)?;
        Ok(Self {
            url: format!("http://127.0.0.1:{port}/"),
            port,
            stop,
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
            "<script data-tessik-bridge=\"true\">{bridge}</script>\n",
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
        bridge = FRAME_BRIDGE_SCRIPT,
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

fn serve(
    listener: TcpListener,
    html: Arc<String>,
    csp: Arc<String>,
    expected_host: String,
    stop: Arc<AtomicBool>,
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
        handle_connection(&mut stream, &html, &csp, &expected_host);
    }
}

fn handle_connection(stream: &mut TcpStream, html: &str, csp: &str, expected_host: &str) {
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
    let request_text = String::from_utf8_lossy(&buffer);
    let head = request_text
        .split_once("\r\n\r\n")
        .map_or(request_text.as_ref(), |(head, _)| head);
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut host_count = 0usize;
    let mut host_matches = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("host") {
            host_count += 1;
            host_matches = value.trim() == expected_host;
        }
    }
    let has_exact_host = host_count == 1 && host_matches;
    let mut parts = request_line.split_ascii_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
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
        for marker in [
            "tauri",
            "electron",
            "neural",
            "desktop",
            "webkit",
            "wkwebview",
            "invoke(",
            "harness",
            "shell",
        ] {
            assert!(
                !lower.contains(marker),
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
}
