//! Minimal loopback HTTP/1.1 client for the Hub contract routes.
//!
//! Uses plain `std::net::TcpStream` with exact loopback `Host` headers, no
//! `Origin`, bounded timeouts, and bounded response sizes. Response bodies
//! and transport details never enter error messages.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use crate::error::CliError;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

/// Send a `GET` request to the Hub loopback port.
///
/// `token` is only attached to authenticated routes (`/api/snapshot`); the
/// caller passes `None` for the unauthenticated `/api/meta` probe.
pub(crate) fn get(port: u16, path: &str, token: Option<&str>) -> Result<Response, CliError> {
    let mut stream = connect(port)?;

    let mut request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nConnection: close\r\n"
    );
    if let Some(token) = token {
        request.push_str("Authorization: Bearer ");
        request.push_str(token);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");

    send_request(&mut stream, request.as_bytes())?;
    read_response(stream)
}

/// Send a JSON `POST` request to an authenticated Hub route.
///
/// Request bodies are never included in error messages; transport failures
/// map to `hub_unreachable` and response framing errors to
/// `invalid_response`.
pub(crate) fn post_json(
    port: u16,
    path: &str,
    token: Option<&str>,
    body: &[u8],
) -> Result<Response, CliError> {
    let mut stream = connect(port)?;

    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(token) = token {
        request.push_str("Authorization: Bearer ");
        request.push_str(token);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");

    send_request(&mut stream, request.as_bytes())?;
    send_request(&mut stream, body)?;
    read_response(stream)
}

fn connect(port: u16) -> Result<TcpStream, CliError> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let stream =
        TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|_| CliError::HubUnreachable)?;
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|_| CliError::HubUnreachable)?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(|_| CliError::HubUnreachable)?;
    Ok(stream)
}

fn send_request(stream: &mut TcpStream, bytes: &[u8]) -> Result<(), CliError> {
    stream
        .write_all(bytes)
        .map_err(|_| CliError::HubUnreachable)?;
    stream.flush().map_err(|_| CliError::HubUnreachable)?;
    Ok(())
}

fn read_response(stream: TcpStream) -> Result<Response, CliError> {
    let mut reader = BufReader::new(stream);

    let mut head = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read =
            read_line_bounded(&mut reader, &mut line, MAX_HEADER_BYTES).map_err(map_read_error)?;
        if read == 0 {
            return Err(CliError::InvalidResponse);
        }
        head.extend_from_slice(&line);
        if head.len() > MAX_HEADER_BYTES {
            return Err(CliError::InvalidResponse);
        }
        if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
            break;
        }
    }

    let head_text = std::str::from_utf8(&head).map_err(|_| CliError::InvalidResponse)?;
    let mut lines = head_text.split('\n');
    let status_line = lines
        .next()
        .map(|line| line.trim_end_matches(['\r', '\n']))
        .ok_or(CliError::InvalidResponse)?;
    let mut status_parts = status_line.split_whitespace();
    let version = status_parts.next().ok_or(CliError::InvalidResponse)?;
    if !version.starts_with("HTTP/1.") {
        return Err(CliError::InvalidResponse);
    }
    let status_text = status_parts.next().ok_or(CliError::InvalidResponse)?;
    if status_text.len() != 3 || !status_text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(CliError::InvalidResponse);
    }
    let status: u16 = status_text.parse().map_err(|_| CliError::InvalidResponse)?;

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for raw_line in lines {
        let header_line = raw_line.trim_end_matches(['\r', '\n']);
        if header_line.is_empty() {
            break;
        }
        let (name, value) = header_line
            .split_once(':')
            .ok_or(CliError::InvalidResponse)?;
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        match name.as_str() {
            "content-length" => {
                if content_length.is_some() {
                    return Err(CliError::InvalidResponse);
                }
                let parsed: usize = value.parse().map_err(|_| CliError::InvalidResponse)?;
                if parsed > MAX_BODY_BYTES {
                    return Err(CliError::InvalidResponse);
                }
                content_length = Some(parsed);
            }
            "transfer-encoding"
                if value
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case("chunked")) =>
            {
                chunked = true;
            }
            _ => {}
        }
    }

    let body = if chunked {
        read_chunked_body(&mut reader)?
    } else if let Some(length) = content_length {
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).map_err(map_exact_read_error)?;
        body
    } else {
        let mut body = Vec::new();
        let mut limited = reader.take((MAX_BODY_BYTES + 1) as u64);
        limited.read_to_end(&mut body).map_err(map_read_error)?;
        if body.len() > MAX_BODY_BYTES {
            return Err(CliError::InvalidResponse);
        }
        body
    };

    Ok(Response { status, body })
}

fn read_chunked_body<R: BufRead>(reader: &mut R) -> Result<Vec<u8>, CliError> {
    let mut body = Vec::new();
    loop {
        let mut size_line = Vec::new();
        let read = read_line_bounded(reader, &mut size_line, 1024).map_err(map_read_error)?;
        if read == 0 {
            return Err(CliError::InvalidResponse);
        }
        let size_text = std::str::from_utf8(&size_line)
            .map_err(|_| CliError::InvalidResponse)?
            .trim_end_matches(['\r', '\n']);
        let size_hex = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16).map_err(|_| CliError::InvalidResponse)?;
        if size == 0 {
            loop {
                let mut trailer = Vec::new();
                let read = read_line_bounded(reader, &mut trailer, 1024).map_err(map_read_error)?;
                if read == 0 {
                    return Err(CliError::InvalidResponse);
                }
                if trailer == b"\r\n" || trailer == b"\n" {
                    break;
                }
            }
            break;
        }
        if body.len().saturating_add(size) > MAX_BODY_BYTES {
            return Err(CliError::InvalidResponse);
        }
        let start = body.len();
        body.resize(start + size, 0);
        reader
            .read_exact(&mut body[start..])
            .map_err(map_exact_read_error)?;
        let mut terminator = [0u8; 2];
        reader
            .read_exact(&mut terminator)
            .map_err(map_exact_read_error)?;
        if &terminator != b"\r\n" {
            return Err(CliError::InvalidResponse);
        }
    }
    Ok(body)
}

fn read_line_bounded<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    max: usize,
) -> Result<usize, std::io::Error> {
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(line.len());
        }
        let (consume, done) = match buf.iter().position(|&byte| byte == b'\n') {
            Some(position) => {
                let take = position + 1;
                if line.len() + take > max {
                    return Err(std::io::Error::new(ErrorKind::InvalidData, "line too long"));
                }
                line.extend_from_slice(&buf[..take]);
                (take, true)
            }
            None => {
                if line.len() + buf.len() > max {
                    return Err(std::io::Error::new(ErrorKind::InvalidData, "line too long"));
                }
                line.extend_from_slice(buf);
                (buf.len(), false)
            }
        };
        reader.consume(consume);
        if done {
            return Ok(line.len());
        }
    }
}

fn map_exact_read_error(err: std::io::Error) -> CliError {
    if err.kind() == ErrorKind::UnexpectedEof {
        CliError::InvalidResponse
    } else {
        map_read_error(err)
    }
}

fn map_read_error(err: std::io::Error) -> CliError {
    if err.kind() == ErrorKind::InvalidData {
        CliError::InvalidResponse
    } else {
        CliError::HubUnreachable
    }
}
