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
use tessik_core::{REDACTED, Redactor, Secret};
use time::OffsetDateTime;
use time::format_description::{self, OwnedFormatItem};

use crate::error::HubError;
use crate::home;
use crate::runtime::RuntimeState;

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

    /// Redact registered secrets, credential patterns, and filesystem paths
    /// from arbitrary text before it is persisted, logged, or returned.
    ///
    /// This reuses the Hub's logger redactor so persisted effect failures and
    /// log lines apply the same registered-secret and bearer/API-key/sk-token
    /// filtering, with absolute filesystem path tokens removed as a final
    /// defense in depth.
    pub fn redact_text(&self, input: &str) -> String {
        let redacted = {
            let state = self.lock();
            state.redactor.redact(input)
        };
        redact_filesystem_paths(&redacted)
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

    /// Log the sanitized OMP runtime startup probe outcome.
    ///
    /// Only the typed outcome, reason, and verified manifest facts are
    /// recorded; no filesystem paths, raw errors, prompts, framing, or secrets
    /// are accepted here. The line still passes through the normal redactor
    /// and rotation path.
    pub fn log_runtime_probe(&self, runtime: &RuntimeState) -> Result<(), HubError> {
        let value = match runtime {
            RuntimeState::Available(info) => json!({
                "timestamp": timestamp_now(),
                "level": "info",
                "event": "omp_runtime_probe",
                "outcome": "available",
                "manifestSha256": info.manifest_sha256.as_str(),
                "ompVersion": info.omp_version.as_str(),
                "cached": info.cached,
            }),
            RuntimeState::Unavailable(unavailable) => json!({
                "timestamp": timestamp_now(),
                "level": "warn",
                "event": "omp_runtime_probe",
                "outcome": "unavailable",
                "reason": unavailable.reason.as_str(),
            }),
        };
        self.write_value(value)
    }

    /// Log one sanitized session role-change outcome.
    ///
    /// Only the Session key, role, outcome variant, and provider for a
    /// missing provider key are accepted; targets, key material, prompts, and
    /// raw errors never reach the log line.
    pub fn log_session_role_change(
        &self,
        level: &str,
        role: &str,
        session_key: &str,
        outcome: &str,
        provider: Option<&str>,
    ) -> Result<(), HubError> {
        let mut value = json!({
            "timestamp": timestamp_now(),
            "level": level,
            "event": "session_role_change",
            "role": role,
            "sessionKey": session_key,
            "outcome": outcome,
        });
        if let Some(provider) = provider {
            value["provider"] = Value::String(provider.to_string());
        }
        self.write_value(value)
    }

    /// Log a sanitized session role notification failure reason.
    pub fn log_session_role_notify_error(&self, role: &str, reason: &str) -> Result<(), HubError> {
        self.write_value(json!({
            "timestamp": timestamp_now(),
            "level": "warn",
            "event": "session_role_notify_error",
            "role": role,
            "reason": reason,
        }))
    }

    /// Log one sanitized post-commit host effect executor failure.
    ///
    /// Only the typed effect kind and normalized failure message are recorded;
    /// the message passes through the standard redactor and rotation path.
    pub fn log_host_effect_error(&self, effect: &str, message: &str) -> Result<(), HubError> {
        let redacted = self.redact_text(message);
        let message = tessik_core::normalize_effect_error_message(&redacted);
        self.write_value(json!({
            "timestamp": timestamp_now(),
            "level": "warn",
            "event": "host_effect_error",
            "effect": effect,
            "message": message,
        }))
    }

    /// Log one sanitized post-commit turn cut-off recovery failure.
    ///
    /// Only the provider keychain account name and the typed error's static,
    /// payload-free message are accepted; no raw store error, key material, or
    /// prompts reach the log line.
    pub fn log_turn_cutoff_recovery_error(
        &self,
        provider: &str,
        reason: &str,
    ) -> Result<(), HubError> {
        self.write_value(json!({
            "timestamp": timestamp_now(),
            "level": "warn",
            "event": "turn_cutoff_recovery_error",
            "provider": provider,
            "reason": reason,
        }))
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

/// Replace absolute filesystem path tokens (POSIX, home-relative, Windows
/// drive, and UNC) with [`REDACTED`].
///
/// This complements the core [`Redactor`], which filters registered secrets
/// and credential-like patterns but has no filesystem-path rule. Non-path
/// prose is left byte-for-byte unchanged.
fn redact_filesystem_paths(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut copied = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if is_path_token_start(bytes, index) {
            let mut end = index;
            while end < bytes.len() && !is_path_delimiter(bytes[end]) {
                end += 1;
            }
            let token = &input[index..end];
            if looks_like_filesystem_path(token) {
                out.push_str(&input[copied..index]);
                out.push_str(REDACTED);
                copied = end;
                index = end;
                continue;
            }
        }
        index += 1;
    }
    out.push_str(&input[copied..]);
    out
}

fn is_path_token_start(bytes: &[u8], index: usize) -> bool {
    let boundary = index == 0 || is_path_start_boundary(bytes[index - 1]);
    if !boundary {
        return false;
    }
    let byte = bytes[index];
    if matches!(byte, b'/' | b'~' | b'\\') {
        return true;
    }
    byte.is_ascii_alphabetic()
        && index + 2 < bytes.len()
        && bytes[index + 1] == b':'
        && matches!(bytes[index + 2], b'\\' | b'/')
}

fn is_path_start_boundary(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'"' | b'\'' | b'(' | b'[' | b'{' | b'<' | b'>' | b'=' | b',' | b';' | b':'
        )
}

fn is_path_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'"' | b'\'' | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'<' | b'>' | b',' | b';'
        )
}

fn looks_like_filesystem_path(token: &str) -> bool {
    let bytes = token.as_bytes();
    if let Some(rest) = token.strip_prefix('/') {
        return !rest.is_empty()
            && rest
                .bytes()
                .any(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    }
    if token.starts_with("~/") || token.starts_with("~\\") {
        return token.len() > 2;
    }
    if token.starts_with("\\\\") {
        return token.len() > 2;
    }
    bytes.len() >= 4
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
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
    fn redact_text_applies_registered_secrets_patterns_and_paths() {
        let dir = tempdir().expect("tempdir");
        let logger = HubLogger::open(dir.path()).expect("open logger");
        logger.register_secret(Secret::new("loaded-text-marker-1"));
        let redacted = logger.redact_text(
            "failed at /home/private/tessik/state.db with Authorization: Bearer bearer-text-marker-2 \
             api_key=api-text-marker-3 sk-live-text-marker-4 loaded-text-marker-1",
        );
        for marker in [
            "/home/private/tessik/state.db",
            "bearer-text-marker-2",
            "api-text-marker-3",
            "sk-live-text-marker-4",
            "loaded-text-marker-1",
        ] {
            assert!(!redacted.contains(marker), "leaked {marker} in {redacted}");
        }
        assert!(redacted.contains(REDACTED), "redacted text was {redacted}");
        assert!(redacted.contains("failed at [redacted]"), "{redacted}");
        assert_eq!(
            logger.redact_text("host effect handler unavailable"),
            "host effect handler unavailable"
        );
        assert_eq!(
            logger.redact_text("renewal session directory must match previous session directory"),
            "renewal session directory must match previous session directory"
        );
    }

    #[test]
    fn runtime_probe_event_is_structured_and_sanitized() {
        use crate::runtime::{
            RuntimeInfo, RuntimeState, RuntimeUnavailable, RuntimeUnavailableReason,
        };

        let dir = tempdir().expect("tempdir");
        let logger = HubLogger::open(dir.path()).expect("open logger");
        let info = RuntimeInfo {
            manifest_sha256: "a".repeat(64),
            omp_version: "18.12.6".to_string(),
            capabilities: tessik_agent::omp::OmpCapabilities {
                native_mid_turn_steering: true,
            },
            cached: true,
        };
        logger
            .log_runtime_probe(&RuntimeState::Available(info.clone()))
            .expect("log available runtime");
        logger
            .log_runtime_probe(&RuntimeState::Unavailable(RuntimeUnavailable {
                reason: RuntimeUnavailableReason::from(
                    tessik_agent::omp::ProbeErrorKind::ToolNames,
                ),
            }))
            .expect("log unavailable runtime");

        let text =
            fs::read_to_string(dir.path().join("logs").join(ACTIVE_LOG_NAME)).expect("read log");
        let events: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("structured log line"))
            .filter(|value| value["event"] == json!("omp_runtime_probe"))
            .collect();
        assert_eq!(events.len(), 2, "log was {text}");

        let available = &events[0];
        assert_eq!(available["level"], json!("info"));
        assert_eq!(available["outcome"], json!("available"));
        assert_eq!(available["manifestSha256"], json!(info.manifest_sha256));
        assert_eq!(available["ompVersion"], json!("18.12.6"));
        assert_eq!(available["cached"], json!(true));
        assert!(available.get("reason").is_none());
        for key in ["path", "error", "message", "secret", "token"] {
            assert!(available.get(key).is_none(), "unexpected field {key}");
        }

        let unavailable = &events[1];
        assert_eq!(unavailable["level"], json!("warn"));
        assert_eq!(unavailable["outcome"], json!("unavailable"));
        assert_eq!(unavailable["reason"], json!("tool_names"));
        assert!(unavailable.get("manifestSha256").is_none());
        assert!(unavailable.get("ompVersion").is_none());
        assert!(unavailable.get("cached").is_none());
        let keys: Vec<&str> = unavailable
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys.len(), 5, "unexpected fields: {keys:?}");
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
