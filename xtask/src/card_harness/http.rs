//! Raw synchronous loopback HTTP client for harness checks.
//!
//! The harness intentionally avoids an HTTP client dependency so request
//! headers, exact wire bodies, duplicate headers (such as `Range`), and
//! status/header assertions stay explicit over a plain loopback `TcpStream`.

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::Value;

/// Timeout applied to connect, read, and write operations.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum accepted response header block size in bytes.
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Failed loopback HTTP request or malformed response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpError {
    message: String,
}

impl HttpError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for HttpError {}

/// One HTTP header name/value pair in wire order.
pub type Header = (String, String);

/// Decoded HTTP response with exact body bytes and ordered headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<Header>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// First header value matching `name` case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// All header values matching `name` case-insensitively in wire order.
    pub fn headers_named(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    /// Response body decoded as lossy UTF-8.
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Decode the response body as a typed JSON value.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, HttpError> {
        serde_json::from_slice(&self.body)
            .map_err(|error| HttpError::new(format!("invalid JSON response: {error}")))
    }

    /// Decode the response body as an untyped JSON value.
    pub fn json_value(&self) -> Result<Value, HttpError> {
        self.json()
    }
}

/// Perform one HTTP/1.1 request against loopback `127.0.0.1:{port}`.
pub fn request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[Header],
    body: &[u8],
) -> Result<HttpResponse, HttpError> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, HTTP_TIMEOUT)
        .map_err(|error| HttpError::new(format!("connect 127.0.0.1:{port}: {error}")))?;
    stream
        .set_read_timeout(Some(HTTP_TIMEOUT))
        .map_err(|error| HttpError::new(format!("set read timeout: {error}")))?;
    stream
        .set_write_timeout(Some(HTTP_TIMEOUT))
        .map_err(|error| HttpError::new(format!("set write timeout: {error}")))?;

    let mut head = format!("{method} {path} HTTP/1.1\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    head.push_str("Connection: close\r\n\r\n");
    stream
        .write_all(head.as_bytes())
        .map_err(|error| HttpError::new(format!("write request head: {error}")))?;
    if !body.is_empty() {
        stream
            .write_all(body)
            .map_err(|error| HttpError::new(format!("write request body: {error}")))?;
    }
    stream
        .flush()
        .map_err(|error| HttpError::new(format!("flush request: {error}")))?;

    let mut reader = BufReader::new(stream);
    let mut response_head = Vec::new();
    loop {
        let mut line = Vec::new();
        let read = reader
            .read_until(b'\n', &mut line)
            .map_err(|error| HttpError::new(format!("read response headers: {error}")))?;
        if read == 0 {
            return Err(HttpError::new(
                "connection closed before response headers completed",
            ));
        }
        response_head.extend_from_slice(&line);
        if response_head.ends_with(b"\r\n\r\n") {
            break;
        }
        if response_head.len() >= MAX_HEADER_BYTES {
            return Err(HttpError::new("response header block exceeded limit"));
        }
    }

    let head_text = String::from_utf8(response_head)
        .map_err(|_| HttpError::new("response headers are not valid UTF-8"))?;
    let mut lines = head_text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| HttpError::new("missing status line"))?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(HttpError::new(format!(
            "invalid HTTP status line {status_line:?}"
        )));
    }
    let status = parts
        .next()
        .ok_or_else(|| HttpError::new(format!("missing status code in {status_line:?}")))?
        .parse::<u16>()
        .map_err(|error| HttpError::new(format!("invalid status code: {error}")))?;

    let mut response_headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| HttpError::new(format!("malformed response header {line:?}")))?;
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
            value.parse::<usize>().map_err(|error| {
                HttpError::new(format!("invalid content-length {value:?}: {error}"))
            })
        })
        .transpose()?;

    let response_body = if method.eq_ignore_ascii_case("HEAD") {
        Vec::new()
    } else if chunked {
        read_chunked(&mut reader)?
    } else if let Some(length) = content_length {
        let mut body = vec![0u8; length];
        reader
            .read_exact(&mut body)
            .map_err(|error| HttpError::new(format!("read response body: {error}")))?;
        body
    } else {
        let mut body = Vec::new();
        reader
            .read_to_end(&mut body)
            .map_err(|error| HttpError::new(format!("read response body: {error}")))?;
        body
    };

    Ok(HttpResponse {
        status,
        headers: response_headers,
        body: response_body,
    })
}

fn read_chunked<R: BufRead>(reader: &mut R) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| HttpError::new(format!("read chunk size: {error}")))?;
        if read == 0 {
            return Err(HttpError::new("unexpected EOF reading chunk size"));
        }
        let size_text = line.trim().split(';').next().unwrap_or("");
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|error| HttpError::new(format!("invalid chunk size {line:?}: {error}")))?;
        if size == 0 {
            loop {
                let mut trailer = String::new();
                let read = reader
                    .read_line(&mut trailer)
                    .map_err(|error| HttpError::new(format!("read chunk trailer: {error}")))?;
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
            .map_err(|error| HttpError::new(format!("read chunk body: {error}")))?;
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|error| HttpError::new(format!("read chunk terminator: {error}")))?;
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_header_lookup_is_case_insensitive_and_preserves_duplicates() {
        let response = HttpResponse {
            status: 200,
            headers: vec![
                ("Content-Type".to_string(), "text/plain".to_string()),
                ("Range".to_string(), "bytes=0-1".to_string()),
                ("range".to_string(), "bytes=2-3".to_string()),
            ],
            body: Vec::new(),
        };
        assert_eq!(response.header("content-type"), Some("text/plain"));
        assert_eq!(
            response.headers_named("RANGE"),
            vec!["bytes=0-1", "bytes=2-3"]
        );
        assert_eq!(response.header("missing"), None);
    }

    #[test]
    fn head_response_does_not_read_declared_body_length() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback listener");
        let port = listener.local_addr().expect("listener address").port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            let mut request = [0u8; 512];
            let _ = stream.read(&mut request).expect("read request");
            stream
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\
                      Content-Type: text/plain\r\nConnection: close\r\n\r\n",
                )
                .expect("write response");
            stream.flush().expect("flush response");
        });

        let response = request(port, "HEAD", "/token", &[], &[]).expect("HEAD request");
        server.join().expect("server thread");

        assert_eq!(response.status, 404);
        assert_eq!(response.header("content-length"), Some("9"));
        assert!(response.body.is_empty());
    }

    #[test]
    fn json_decode_reports_invalid_body() {
        let response = HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: b"not json".to_vec(),
        };
        let error = response.json_value().expect_err("invalid JSON fails");
        assert!(error.to_string().contains("invalid JSON response"));
    }
}
