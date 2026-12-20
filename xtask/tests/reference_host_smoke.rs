//! Smoke tests for the ephemeral loopback reference host server.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use tessik_core::parent_app_csp;
use xtask::card_harness::reference_host::{HostMount, ReferenceHost, reference_host_html};

fn http_request(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to reference host");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    stream.write_all(request.as_bytes()).expect("write request");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).expect("read response");
    String::from_utf8(response).expect("response is utf-8")
}

fn parse_response(raw: &str) -> (u16, Vec<(String, String)>, String) {
    let (head, body) = raw.split_once("\r\n\r\n").expect("response head and body");
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status = status_line
        .split_ascii_whitespace()
        .nth(1)
        .expect("status code")
        .parse::<u16>()
        .expect("numeric status code");
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    (status, headers, body.to_string())
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find_map(|(key, value)| (key == name).then_some(value.as_str()))
}

#[test]
fn live_reference_host_serves_page_and_security_headers() {
    let mounts = vec![HostMount {
        document_id: "doc-live".to_string(),
        url: "http://127.0.0.1:42000/token-live/".to_string(),
    }];
    let host = ReferenceHost::start_with_mounts(&mounts).expect("start reference host");
    assert_eq!(host.url(), format!("http://127.0.0.1:{}/", host.port()));
    let request = format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        host.port()
    );
    let raw = http_request(host.port(), &request);
    let (status, headers, body) = parse_response(&raw);
    assert_eq!(status, 200);
    assert_eq!(body, reference_host_html(&mounts));
    let expected_csp = parent_app_csp();
    let expected_length = body.len().to_string();
    assert_eq!(
        header(&headers, "content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(
        header(&headers, "content-security-policy"),
        Some(expected_csp.as_str())
    );
    assert_eq!(header(&headers, "x-content-type-options"), Some("nosniff"));
    assert_eq!(header(&headers, "cache-control"), Some("no-store"));
    assert_eq!(header(&headers, "referrer-policy"), Some("no-referrer"));
    assert_eq!(
        header(&headers, "content-length"),
        Some(expected_length.as_str())
    );
    assert_eq!(header(&headers, "set-cookie"), None);
    assert_eq!(header(&headers, "access-control-allow-origin"), None);
}

#[test]
fn live_reference_host_404s_other_paths_and_methods_without_reflection() {
    let host = ReferenceHost::start().expect("start reference host");
    let port = host.port();
    let requests = [
        (
            format!("GET /secret-token-123 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
            "secret-token-123",
        ),
        (
            format!("GET /?token=query-token-456 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
            "query-token-456",
        ),
        (
            format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n"),
            "POST",
        ),
        ("GARBAGE\r\n\r\n".to_string(), "GARBAGE"),
    ];
    for (request, secret) in requests {
        let raw = http_request(port, &request);
        let (status, headers, body) = parse_response(&raw);
        assert_eq!(status, 404, "request: {request:?}");
        assert_eq!(body, "Not found");
        assert!(
            !raw.contains(secret),
            "response must not reflect {secret:?}"
        );
        assert_eq!(header(&headers, "x-content-type-options"), Some("nosniff"));
        assert_eq!(header(&headers, "cache-control"), Some("no-store"));
        assert_eq!(header(&headers, "referrer-policy"), Some("no-referrer"));
        assert_eq!(header(&headers, "access-control-allow-origin"), None);
        assert_eq!(header(&headers, "set-cookie"), None);
    }
}

#[test]
fn live_reference_host_rejects_wrong_missing_and_duplicate_host_without_reflection() {
    let host = ReferenceHost::start().expect("start reference host");
    let port = host.port();
    let wrong_port_host = format!("127.0.0.1:{}", port + 1);
    let requests = [
        (
            format!("GET / HTTP/1.1\r\nHost: evil.example:{port}\r\n\r\n"),
            "evil.example",
        ),
        (
            format!("GET / HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"),
            "localhost",
        ),
        (
            format!("GET / HTTP/1.1\r\nHost: {wrong_port_host}\r\n\r\n"),
            wrong_port_host.as_str(),
        ),
        (
            "GET / HTTP/1.1\r\nConnection: close\r\n\r\n".to_string(),
            "",
        ),
        (
            format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
            "",
        ),
    ];
    for (request, secret) in requests {
        let raw = http_request(port, &request);
        let (status, headers, body) = parse_response(&raw);
        assert_eq!(status, 404, "request: {request:?}");
        assert_eq!(body, "Not found");
        if !secret.is_empty() {
            assert!(
                !raw.contains(secret),
                "response must not reflect {secret:?}"
            );
        }
        assert_eq!(header(&headers, "x-content-type-options"), Some("nosniff"));
        assert_eq!(header(&headers, "cache-control"), Some("no-store"));
        assert_eq!(header(&headers, "referrer-policy"), Some("no-referrer"));
        assert_eq!(header(&headers, "access-control-allow-origin"), None);
        assert_eq!(header(&headers, "set-cookie"), None);
    }
}

#[test]
fn shutdown_and_drop_close_the_listener_cleanly() {
    let mut host = ReferenceHost::start().expect("start reference host");
    let port = host.port();
    let request = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let raw = http_request(port, &request);
    assert!(raw.starts_with("HTTP/1.1 200 OK"));

    host.shutdown();
    host.shutdown();
    assert_eq!(host.port(), port);
    assert_eq!(host.url(), format!("http://127.0.0.1:{port}/"));
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    assert!(
        TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err(),
        "listener must be closed after shutdown"
    );

    let dropped = ReferenceHost::start().expect("start second reference host");
    let dropped_port = dropped.port();
    drop(dropped);
    let dropped_addr = SocketAddr::from(([127, 0, 0, 1], dropped_port));
    assert!(
        TcpStream::connect_timeout(&dropped_addr, Duration::from_millis(200)).is_err(),
        "listener must be closed after drop"
    );
}
