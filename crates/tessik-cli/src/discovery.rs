//! Discovery of the Hub loopback endpoint and bootstrap token.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::CliError;

const MAX_HUB_JSON_BYTES: u64 = 64 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HubJsonFile {
    base_url: String,
    token: String,
}

/// Validated loopback Hub endpoint plus bootstrap bearer token.
///
/// `Debug` is redacted so the token can never leak through diagnostics.
pub struct HubConfig {
    port: u16,
    token: String,
}

impl fmt::Debug for HubConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HubConfig")
            .field("port", &self.port)
            .field("token", &"[redacted]")
            .finish()
    }
}

impl HubConfig {
    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }
}

/// Resolve the Tessik home directory using the Hub's `TESSIK_HOME` rules.
///
/// Parity rule: this must stay behaviorally identical to `resolve_home` in
/// `crates/tessik-hub/src/home.rs`; see `docs/architecture/workspace.md`.
/// The CLI cannot depend on `tessik-hub`, so the resolution logic is mirrored.
pub fn resolve_home() -> Result<PathBuf, CliError> {
    if let Some(raw) = std::env::var_os("TESSIK_HOME")
        && !raw.is_empty()
    {
        return Ok(PathBuf::from(raw));
    }
    default_home()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn default_home() -> Result<PathBuf, CliError> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return Ok(PathBuf::from(xdg).join("tessik"));
    }
    non_empty_env("HOME").map(|home| PathBuf::from(home).join(".local/share/tessik"))
}

#[cfg(target_os = "macos")]
fn default_home() -> Result<PathBuf, CliError> {
    non_empty_env("HOME").map(|home| PathBuf::from(home).join("Library/Application Support/tessik"))
}

#[cfg(windows)]
fn default_home() -> Result<PathBuf, CliError> {
    non_empty_env("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("tessik"))
}

#[cfg(not(any(windows, unix)))]
fn default_home() -> Result<PathBuf, CliError> {
    Err(CliError::HubJsonMissing)
}

#[cfg(any(unix, windows))]
fn non_empty_env(name: &str) -> Result<std::ffi::OsString, CliError> {
    match std::env::var_os(name) {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(CliError::HubJsonMissing),
    }
}

/// Read and validate `<home>/hub.json`.
pub fn read_hub_config(home: &Path) -> Result<HubConfig, CliError> {
    let path = home.join("hub.json");
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if !meta.file_type().is_file() || meta.len() > MAX_HUB_JSON_BYTES {
                return Err(CliError::HubJsonInvalid);
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CliError::HubJsonMissing);
        }
        Err(_) => return Err(CliError::HubJsonInvalid),
    }
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CliError::HubJsonMissing);
        }
        Err(_) => return Err(CliError::HubJsonInvalid),
    };
    let parsed: HubJsonFile =
        serde_json::from_slice(&bytes).map_err(|_| CliError::HubJsonInvalid)?;
    let port_text = parsed
        .base_url
        .strip_prefix("http://127.0.0.1:")
        .ok_or(CliError::HubJsonInvalid)?;
    let port = parse_canonical_port(port_text).ok_or(CliError::HubJsonInvalid)?;
    if !is_valid_token(&parsed.token) {
        return Err(CliError::HubJsonInvalid);
    }
    Ok(HubConfig {
        port,
        token: parsed.token,
    })
}

fn parse_canonical_port(text: &str) -> Option<u16> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if text.len() > 1 && text.starts_with('0') {
        return None;
    }
    let port: u16 = text.parse().ok()?;
    (port != 0).then_some(port)
}

fn is_valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 256
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::{is_valid_token, parse_canonical_port};

    #[test]
    fn parse_canonical_port_accepts_canonical_nonzero_ports() {
        for text in ["1", "80", "8080", "65535"] {
            assert_eq!(
                parse_canonical_port(text),
                text.parse::<u16>().ok(),
                "{text}"
            );
        }
    }

    #[test]
    fn parse_canonical_port_rejects_non_canonical_or_out_of_range() {
        for text in [
            "",
            "0",
            "00",
            "01",
            "080",
            "65536",
            "999999999999999999999999",
            "-1",
            "+1",
            " 80",
            "80 ",
            "8a",
            "0x50",
        ] {
            assert_eq!(parse_canonical_port(text), None, "{text:?}");
        }
    }

    #[test]
    fn is_valid_token_accepts_bounded_ascii_token_chars() {
        assert!(is_valid_token("a"));
        assert!(is_valid_token("AZaz09-_"));
        let max_len = "a".repeat(256);
        assert!(is_valid_token(&max_len));
    }

    #[test]
    fn is_valid_token_rejects_empty_overlong_or_disallowed_bytes() {
        assert!(!is_valid_token(""));
        assert!(!is_valid_token(&"a".repeat(257)));
        for token in [
            "bad token",
            "bad/token",
            "bad.token",
            "bad\ntoken",
            "bad\r",
            "tök",
        ] {
            assert!(!is_valid_token(token), "{token:?}");
        }
    }
}
