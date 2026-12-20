//! Real-HTTP tests for the Hub-owned per-card loopback document server.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use tessik_contract::CARD_MOUNTED_FRAMES_MAX;
use tessik_core::{FramePolicyError, assemble_scripted_document};
use tessik_hub::card_frame::{CardFrameError, CardFrameRegistry};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const DOCUMENT_ID: &str = "0190d8f0-0000-7000-8000-000000000101";
// Independently computed base64 SHA-256 CSP sources for known inputs.
const BRIDGE_CSP_SOURCE: &str = "'sha256-RTUYUaqpYn9jWZgndJtrMw2XMB1BqfhFOSe6o+Fi9zE='";
const ALERT_CSP_SOURCE: &str = "'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='";

struct RawResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RawResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

async fn send_raw(addr: SocketAddr, request: &str) -> RawResponse {
    let mut stream = TcpStream::connect(addr)
        .await
        .expect("connect card frame listener");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    stream.flush().await.expect("flush request");

    let mut buf = Vec::new();
    let mut temp = [0u8; 4096];
    let header_end = loop {
        let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut temp))
            .await
            .expect("timed out reading response headers")
            .expect("read response headers");
        assert!(read > 0, "connection closed before response headers");
        buf.extend_from_slice(&temp[..read]);
        if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos;
        }
    };

    let head = String::from_utf8(buf[..header_end].to_vec()).expect("utf8 response head");
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse::<u16>()
        .expect("numeric status code");
    let headers = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(name, value)| (name.trim().to_string(), value.trim().to_string()))
        })
        .collect::<Vec<_>>();
    let content_length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok());

    let mut body = buf[header_end + 4..].to_vec();
    if let Some(length) = content_length {
        while body.len() < length {
            let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut temp))
                .await
                .expect("timed out reading response body")
                .expect("read response body");
            if read == 0 {
                break;
            }
            body.extend_from_slice(&temp[..read]);
        }
        body.truncate(length);
    }

    RawResponse {
        status,
        headers,
        body,
    }
}

fn token_from_url(url: &str, port: u16) -> String {
    let rest = url.strip_prefix("http://").expect("http url");
    let (authority, path) = rest.split_once('/').expect("url path");
    assert_eq!(authority, format!("127.0.0.1:{port}"));
    assert!(!path.is_empty());
    assert!(!path.contains('/'), "url path must be one segment");
    assert!(!path.contains('?'), "url must not carry a query");
    path.to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_document_serves_exact_get_with_required_headers_and_csp() {
    let registry = CardFrameRegistry::new();
    let body = concat!(
        "<p>Scripted</p>",
        "<script>alert(1)</script>",
        "<img src=\"data:image/png;base64,AAAA\">"
    );
    let handle = registry.mount(DOCUMENT_ID, body).await.expect("mount");
    let port = handle.port();
    let url = handle.url();
    let token = token_from_url(&url, port);
    assert_eq!(url, format!("http://127.0.0.1:{port}/{token}"));

    let expected = assemble_scripted_document(DOCUMENT_ID, body).expect("core assembly");
    let request =
        format!("GET /{token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let response = send_raw(SocketAddr::from(([127, 0, 0, 1], port)), &request).await;

    assert_eq!(response.status, 200);
    assert_eq!(response.body, expected.html.as_bytes());
    assert_eq!(
        response.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(
        response.header("content-security-policy"),
        Some(expected.csp.as_str())
    );
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert_eq!(response.header("referrer-policy"), Some("no-referrer"));

    let csp = response
        .header("content-security-policy")
        .expect("csp header");
    assert!(csp.contains(BRIDGE_CSP_SOURCE));
    assert!(csp.contains(ALERT_CSP_SOURCE));
    assert!(csp.contains(&format!(
        "script-src {BRIDGE_CSP_SOURCE} {ALERT_CSP_SOURCE}"
    )));

    for forbidden in [
        "set-cookie",
        "access-control-allow-origin",
        "access-control-allow-credentials",
        "www-authenticate",
        "authorization",
    ] {
        assert!(
            response
                .headers
                .iter()
                .all(|(name, _)| !name.eq_ignore_ascii_case(forbidden)),
            "unexpected header {forbidden}"
        );
    }
    assert!(!contains_token(&response.body, &token));
    handle.shutdown().await;
}

fn contains_token(bytes: &[u8], token: &str) -> bool {
    let needle = token.as_bytes();
    !needle.is_empty() && bytes.windows(needle.len()).any(|window| window == needle)
}

fn assert_404_policy_headers(response: &RawResponse) {
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert_eq!(response.header("referrer-policy"), Some("no-referrer"));
    for forbidden in [
        "set-cookie",
        "access-control-allow-origin",
        "access-control-allow-credentials",
        "www-authenticate",
        "authorization",
    ] {
        assert!(
            response
                .headers
                .iter()
                .all(|(name, _)| !name.eq_ignore_ascii_case(forbidden)),
            "unexpected header {forbidden}"
        );
    }
}

fn assert_uniform_404_without_token(response: &RawResponse, tokens: &[&str]) {
    assert_eq!(response.status, 404);
    assert_eq!(response.body, b"not found");
    assert_404_policy_headers(response);
    for token in tokens {
        assert!(!contains_token(&response.body, token), "body leaked token");
        for (name, value) in &response.headers {
            assert!(!name.contains(token), "header name leaked token");
            assert!(!value.contains(token), "header value leaked token");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_wrong_host_path_method_and_query_with_uniform_404() {
    let registry = CardFrameRegistry::new();
    let handle = registry
        .mount(DOCUMENT_ID, "<p>Rejected</p>")
        .await
        .expect("mount");
    let port = handle.port();
    let token = token_from_url(&handle.url(), port);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let other_port = if port == u16::MAX { port - 1 } else { port + 1 };

    let cases = [
        format!("GET /{token} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"),
        format!(
            "GET /{token} HTTP/1.1\r\nHost: 127.0.0.1:{other_port}\r\nConnection: close\r\n\r\n"
        ),
        format!("GET /{token} HTTP/1.1\r\nConnection: close\r\n\r\n"),
        format!(
            "GET /{token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
        format!(
            "GET /{token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"
        ),
        format!(
            "GET /not-this-token HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
        format!(
            "GET /{token}/extra HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
        format!("GET /{token}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        format!(
            "GET /{token}?draft=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
        format!("GET /{token}? HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        format!("GET /x/{token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        format!(
            "POST /{token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        format!("OPTIONS /{token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        format!(
            "PUT /{token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        format!("DELETE /{token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    ];
    for case in cases {
        let response = send_raw(addr, &case).await;
        assert_uniform_404_without_token(&response, &[&token]);
    }

    let head =
        format!("HEAD /{token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let response = send_raw(addr, &head).await;
    assert_eq!(response.status, 404);
    assert_404_policy_headers(&response);
    assert!(!contains_token(&response.body, &token));
    for (name, value) in &response.headers {
        assert!(!name.contains(&token));
        assert!(!value.contains(&token));
    }

    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_mount_token_is_404_on_another_mount_without_reflection() {
    let registry = CardFrameRegistry::new();
    let first = registry
        .mount(DOCUMENT_ID, "<p>First</p>")
        .await
        .expect("mount first");
    let second = registry
        .mount("0190d8f0-0000-7000-8000-000000000102", "<p>Second</p>")
        .await
        .expect("mount second");
    let first_token = token_from_url(&first.url(), first.port());
    let second_token = token_from_url(&second.url(), second.port());
    assert_ne!(first_token, second_token);

    let request = format!(
        "GET /{first_token} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        second.port()
    );
    let response = send_raw(SocketAddr::from(([127, 0, 0, 1], second.port())), &request).await;
    assert_uniform_404_without_token(&response, &[&first_token, &second_token]);

    first.shutdown().await;
    second.shutdown().await;
}

async fn wait_until_connection_refused(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match TcpStream::connect(("127.0.0.1", port)).await {
            Ok(stream) => {
                drop(stream);
                assert!(
                    Instant::now() < deadline,
                    "listener on port {port} is still accepting connections"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(_) => return,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tokens_are_256_bit_unique_base64url_without_padding() {
    let registry = CardFrameRegistry::new();
    let first = registry
        .mount(DOCUMENT_ID, "<p>Token A</p>")
        .await
        .expect("mount first");
    let second = registry
        .mount(DOCUMENT_ID, "<p>Token B</p>")
        .await
        .expect("mount second");
    let first_token = token_from_url(&first.url(), first.port());
    let second_token = token_from_url(&second.url(), second.port());

    assert_eq!(first_token.len(), 43);
    assert!(
        first_token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    );
    assert!(!first_token.contains('='));
    let decoded = URL_SAFE_NO_PAD
        .decode(&first_token)
        .expect("base64url decode");
    assert_eq!(decoded.len(), 32);
    assert_ne!(first_token, second_token);

    first.shutdown().await;
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_shutdown_and_drop_stop_listening_and_release_capacity() {
    let registry = CardFrameRegistry::new();
    let handle = registry
        .mount(DOCUMENT_ID, "<p>Shutdown</p>")
        .await
        .expect("mount");
    let port = handle.port();
    let token = token_from_url(&handle.url(), port);
    let live = send_raw(
        SocketAddr::from(([127, 0, 0, 1], port)),
        &format!("GET /{token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(live.status, 200);

    handle.shutdown().await;
    wait_until_connection_refused(port).await;
    let replacement = registry
        .mount(DOCUMENT_ID, "<p>After shutdown</p>")
        .await
        .expect("mount after shutdown");

    let dropped_port = replacement.port();
    drop(replacement);
    wait_until_connection_refused(dropped_port).await;
    let after_drop = registry
        .mount(DOCUMENT_ID, "<p>After drop</p>")
        .await
        .expect("mount after drop");
    after_drop.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mount_cap_is_eight_and_unmount_frees_a_slot() {
    let registry = CardFrameRegistry::new();
    let mut handles = Vec::new();
    for index in 0..CARD_MOUNTED_FRAMES_MAX {
        let handle = registry
            .mount(DOCUMENT_ID, "<p>Within cap</p>")
            .await
            .unwrap_or_else(|error| panic!("mount {index} within cap failed: {error}"));
        handles.push(handle);
    }
    assert_eq!(CARD_MOUNTED_FRAMES_MAX, 8);

    let error = registry
        .mount(DOCUMENT_ID, "<p>Overflow</p>")
        .await
        .expect_err("ninth mount must be refused");
    assert!(matches!(error, CardFrameError::FrameLimitReached));
    assert_eq!(error.to_string(), "mounted card frame limit reached");
    assert!(!format!("{error:?}").contains("token"));
    assert!(!error.to_string().contains("token"));

    let removed = handles.pop().expect("one mounted handle");
    drop(removed);
    let replacement = registry
        .mount(DOCUMENT_ID, "<p>Replacement</p>")
        .await
        .expect("unmount frees a slot");

    for handle in handles {
        handle.shutdown().await;
    }
    replacement.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_errors_are_typed_and_do_not_allocate_slots() {
    let registry = CardFrameRegistry::new();
    for _ in 0..12 {
        let invalid_id = registry
            .mount("bad id!", "<p>x</p>")
            .await
            .expect_err("invalid document id refused");
        assert!(matches!(
            invalid_id,
            CardFrameError::Policy(FramePolicyError::InvalidDocumentId)
        ));
        assert_eq!(
            invalid_id.to_string(),
            FramePolicyError::InvalidDocumentId.to_string()
        );

        let invalid_body = registry
            .mount(DOCUMENT_ID, "<img src=\"https://example.com/secret.png\">")
            .await
            .expect_err("invalid body refused");
        assert!(matches!(
            invalid_body,
            CardFrameError::Policy(FramePolicyError::InvalidBody)
        ));
        assert_eq!(
            invalid_body.to_string(),
            FramePolicyError::InvalidBody.to_string()
        );
        assert!(!invalid_body.to_string().contains("example.com"));
    }

    let mut handles = Vec::new();
    for _ in 0..CARD_MOUNTED_FRAMES_MAX {
        handles.push(
            registry
                .mount(DOCUMENT_ID, "<p>Still has all slots</p>")
                .await
                .expect("policy failures must not consume mount slots"),
        );
    }
    for handle in handles {
        handle.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handle_and_error_debug_display_never_expose_tokens() {
    let registry = CardFrameRegistry::new();
    let handle = registry
        .mount(DOCUMENT_ID, "<p>Redacted</p>")
        .await
        .expect("mount");
    let token = token_from_url(&handle.url(), handle.port());
    let handle_debug = format!("{handle:?}");
    assert!(!handle_debug.contains(&token));
    assert!(handle_debug.contains("redacted"));

    let error = registry
        .mount(DOCUMENT_ID, "<img src=\"https://example.com/secret.png\">")
        .await
        .expect_err("invalid body refused");
    assert!(!format!("{error:?}").contains(&token));
    assert!(!error.to_string().contains(&token));

    handle.shutdown().await;
}

#[test]
fn card_frame_module_uses_no_request_logger() {
    let source = include_str!("../src/card_frame.rs");
    for forbidden in [
        "HubLogger",
        "tracing",
        "log::",
        "println!",
        "eprintln!",
        "dbg!",
    ] {
        assert!(
            !source.contains(forbidden),
            "card_frame module must not use {forbidden}"
        );
    }
}
