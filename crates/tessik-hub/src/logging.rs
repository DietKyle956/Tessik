//! Structured, rotated, redacted Hub logging and request correlation.
//!
//! Logs live under `<TESSIK_HOME>/logs/hub.log` with mode `0600`. The active
//! file rotates at exactly 10 MiB and retains at most five files total
//! (`hub.log` plus `hub.log.1` .. `hub.log.4`). Every outgoing line is a JSON
//! object with `timestamp`, `level`, and `event`, and request-correlated
//! events carry `requestId`.
//!
//! Call sites never pass headers, query strings, bodies, raw frames, prompts,
//! or tokens into the logger. Redaction is applied to every serialized line as
//! defense in depth: loaded secret values, bearer/API-key patterns, and
//! `sk-...`-style tokens are replaced with `[redacted]`.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde_json::{Value, json};
use tessik_core::{Redactor, Secret};
use time::OffsetDateTime;
use time::format_description::{self, OwnedFormatItem};

use crate::error::HubError;
use crate::home;

/// Rotate before a write that would exceed this size.
pub const LOG_ROTATION_THRESHOLD_BYTES: u64 = 10 * 1024 * 1024;
/// Maximum retained log files: active plus four rotated files.
pub const LOG_MAX_FILES: usize = 5;
/// Active log file name beneath `<TESSIK_HOME>/logs/`.
pub const ACTIVE_LOG_NAME: &str = "hub.log";

static TIMESTAMP_FORMAT: LazyLock<Option<OwnedFormatItem>> = LazyLock::new(|| {
    format_description::parse_owned::<2>(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z",
    )
    .ok()
});

static REQUEST_ID_FALLBACK: AtomicU64 = AtomicU64::new(0);

/// Per-request correlation identifier shared by error envelopes and log lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(String);

impl RequestId {
    /// Generate a unique non-empty request identifier from OS randomness.
    ///
    /// Sixteen random bytes are rendered as 32 lowercase hex characters. If the
    /// OS random source fails unexpectedly, fall back to a process-scoped
    /// counter mixed with the current time so requests remain correlatable.
    pub fn generate() -> Self {
        let mut bytes = [0u8; 16];
        if getrandom::fill(&mut bytes).is_ok() {
            let mut out = String::with_capacity(32);
            for byte in bytes {
                use std::fmt::Write as _;
                let _ = write!(out, "{byte:02x}");
            }
            return Self(out);
        }
        let counter = REQUEST_ID_FALLBACK.fetch_add(1, Ordering::Relaxed);
        let nanos = OffsetDateTime::now_utc().unix_timestamp_nanos();
        Self(format!("fallback-{}-{nanos}-{counter}", std::process::id()))
    }

    /// View the identifier as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Hub logger shared by the server and WebSocket transports.
pub struct HubLogger {
    inner: Mutex<LoggerState>,
}

struct LoggerState {
    logs_dir: PathBuf,
    active_path: PathBuf,
    file: Option<File>,
    active_len: u64,
    redactor: Redactor,
}

impl HubLogger {
    /// Open (or create) `<home>/logs/hub.log` and append a startup line.
    ///
    /// The logs directory is enforced `0700`, every existing log path must be a
    /// regular owner-owned file (symlinks and non-regular paths fail closed),
    /// and existing log files are enforced `0600`. If the active file is already
    /// at or above the rotation threshold, the startup write rotates first.
    pub fn open(home: &Path) -> Result<Self, HubError> {
        let logs_dir = home.join("logs");
        home::ensure_owned_dir(&logs_dir)?;
        let active_path = logs_dir.join(ACTIVE_LOG_NAME);

        validate_and_enforce_log_paths(&logs_dir)?;

        let file = open_active_append(&active_path)?;
        let active_len = file
            .metadata()
            .map_err(|err| HubError::io("reading hub log metadata", err))?
            .len();

        let logger = Self {
            inner: Mutex::new(LoggerState {
                logs_dir,
                active_path,
                file: Some(file),
                active_len,
                redactor: Redactor::default(),
            }),
        };
        logger.write_value(json!({
            "timestamp": timestamp_now(),
            "level": "info",
            "event": "hub_started",
        }))?;
        Ok(logger)
    }

    /// Register a secret value so every future log line redacts it.
    pub fn register_secret(&self, secret: Secret) {
        self.lock().redactor.register_secret(secret);
    }

    /// Log one completed HTTP request with its correlation identifier.
    ///
    /// `path` must already exclude any query string, and no headers or bodies
    /// are accepted here.
    pub fn log_http_request(
        &self,
        request_id: &RequestId,
        method: &str,
        path: &str,
        status: u16,
    ) -> Result<(), HubError> {
        self.write_value(json!({
            "timestamp": timestamp_now(),
            "level": "info",
            "event": "http_request",
            "requestId": request_id.as_str(),
            "method": method,
            "path": path,
            "status": status,
        }))
    }

    /// Log one WebSocket lifecycle or error event with its connection ID.
    pub fn log_ws_event(
        &self,
        request_id: &RequestId,
        level: &str,
        event: &str,
        outcome: Option<&str>,
    ) -> Result<(), HubError> {
        let mut value = json!({
            "timestamp": timestamp_now(),
            "level": level,
            "event": event,
            "requestId": request_id.as_str(),
            "path": "/ws",
        });
        if let Some(outcome) = outcome {
            value["outcome"] = Value::String(outcome.to_string());
        }
        self.write_value(value)
    }

    fn lock(&self) -> MutexGuard<'_, LoggerState> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn write_value(&self, value: Value) -> Result<(), HubError> {
        let mut state = self.lock();
        let encoded = serde_json::to_string(&value).map_err(|err| {
            HubError::io(
                "encoding hub log line",
                std::io::Error::other(err.to_string()),
            )
        })?;
        let redacted = state.redactor.redact(&encoded);
        let mut line = redacted.into_bytes();
        line.push(b'\n');

        let len = line.len() as u64;
        if state.active_len >= LOG_ROTATION_THRESHOLD_BYTES
            || state.active_len.saturating_add(len) > LOG_ROTATION_THRESHOLD_BYTES
        {
            rotate_logs(&mut state)?;
        }

        let Some(file) = state.file.as_mut() else {
            return Err(HubError::io(
                "writing hub log",
                std::io::Error::other("active log file is not open"),
            ));
        };
        file.write_all(&line)
            .map_err(|err| HubError::io("writing hub log", err))?;
        state.active_len = state.active_len.saturating_add(len);
        Ok(())
    }
}

fn validate_and_enforce_log_paths(logs_dir: &Path) -> Result<(), HubError> {
    for path in log_paths(logs_dir) {
        if home::file_exists_check(&path)? {
            home::enforce_file_mode(&path, 0o600)?;
        }
    }
    Ok(())
}

fn log_paths(logs_dir: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    (0..LOG_MAX_FILES).map(|index| rotated_log_path(logs_dir, index))
}

fn rotated_log_path(logs_dir: &Path, index: usize) -> PathBuf {
    if index == 0 {
        logs_dir.join(ACTIVE_LOG_NAME)
    } else {
        logs_dir.join(format!("{ACTIVE_LOG_NAME}.{index}"))
    }
}

fn open_active_append(path: &Path) -> Result<File, HubError> {
    let mut options = OpenOptions::new();
    options.write(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        options.custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits());
    }
    let file = options
        .open(path)
        .map_err(|err| HubError::io("opening hub log", err))?;
    home::enforce_file_mode(path, 0o600)?;
    Ok(file)
}

fn open_active_new(path: &Path) -> Result<File, HubError> {
    let mut options = OpenOptions::new();
    options.write(true).append(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(path)
        .map_err(|err| HubError::io("creating rotated hub log", err))?;
    home::enforce_file_mode(path, 0o600)?;
    Ok(file)
}

fn rotate_logs(state: &mut LoggerState) -> Result<(), HubError> {
    // Drop the open handle before renaming so rotation also works on platforms
    // that refuse to rename an open file.
    state.file.take();

    // Validate every candidate path up front so a symlink or non-regular entry
    // fails closed before any file is moved or removed.
    validate_and_enforce_log_paths(&state.logs_dir)?;

    let paths: Vec<PathBuf> = log_paths(&state.logs_dir).collect();
    let mut exists = Vec::with_capacity(paths.len());
    for path in &paths {
        exists.push(home::file_exists_check(path)?);
    }

    let oldest = LOG_MAX_FILES - 1;
    if exists[oldest] {
        fs::remove_file(&paths[oldest])
            .map_err(|err| HubError::io("removing oldest hub log", err))?;
    }

    for index in (1..LOG_MAX_FILES).rev() {
        let source_index = index - 1;
        if !exists[source_index] {
            continue;
        }
        fs::rename(&paths[source_index], &paths[index])
            .map_err(|err| HubError::io("rotating hub log", err))?;
        home::enforce_file_mode(&paths[index], 0o600)?;
    }

    let file = open_active_new(&state.active_path)?;
    state.file = Some(file);
    state.active_len = 0;
    Ok(())
}

fn timestamp_now() -> String {
    let now = OffsetDateTime::now_utc();
    if let Some(format) = TIMESTAMP_FORMAT.as_ref()
        && let Ok(text) = now.format(format)
    {
        return text;
    }
    format!("{}", now.unix_timestamp_nanos() / 1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tessik_core::REDACTED;

    #[test]
    fn logger_applies_redaction_to_outgoing_lines() {
        let dir = tempdir().expect("tempdir");
        let logger = HubLogger::open(dir.path()).expect("open logger");
        logger.register_secret(Secret::new("LOADED_SECRET_MARKER"));
        let request_id = RequestId::generate();
        logger
            .log_http_request(
                &request_id,
                "GET",
                "/api/LOADED_SECRET_MARKER/sk-live-marker",
                200,
            )
            .expect("write log");
        let text =
            fs::read_to_string(dir.path().join("logs").join(ACTIVE_LOG_NAME)).expect("read log");
        let request_line = text
            .lines()
            .find(|line| line.contains(request_id.as_str()))
            .expect("request line");
        let value: Value = serde_json::from_str(request_line).expect("json line");
        assert_eq!(value["requestId"], json!(request_id.as_str()));
        assert!(!text.contains("LOADED_SECRET_MARKER"), "log was {text}");
        assert!(!text.contains("sk-live-marker"), "log was {text}");
        assert!(text.contains(REDACTED), "log was {text}");
    }

    #[test]
    fn logger_redacts_bearer_and_api_key_patterns_in_outgoing_lines() {
        let dir = tempdir().expect("tempdir");
        let logger = HubLogger::open(dir.path()).expect("open logger");
        let request_id = RequestId::generate();
        logger
            .log_http_request(
                &request_id,
                "GET",
                "/api/Bearer bearer-marker-1 /x-api-key:api-marker-2 /token=token-marker-3 /sk-live-marker-4",
                404,
            )
            .expect("write log");
        let text =
            fs::read_to_string(dir.path().join("logs").join(ACTIVE_LOG_NAME)).expect("read log");
        for marker in [
            "bearer-marker-1",
            "api-marker-2",
            "token-marker-3",
            "sk-live-marker-4",
        ] {
            assert!(!text.contains(marker), "leaked {marker} in {text}");
        }
        assert!(text.contains(REDACTED), "log was {text}");
    }

    #[test]
    fn request_ids_are_unique_and_non_empty() {
        let first = RequestId::generate();
        let second = RequestId::generate();
        assert!(!first.as_str().is_empty());
        assert!(!second.as_str().is_empty());
        assert_ne!(first, second);
    }
}
