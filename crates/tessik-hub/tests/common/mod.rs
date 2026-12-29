//! Shared helpers for `tessik-hub` real-binary smoke tests.
//!
//! Each integration test binary links this module but uses only a subset of
//! the helpers, so unused-item warnings are suppressed module-wide.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use tessik_store::Store;

/// Sentinel values used to prove request and error surfaces never echo
/// sensitive inputs or internal details.
#[derive(Debug, Clone, Copy)]
pub struct Sentinels {
    pub internal_path: &'static str,
    pub sql_select: &'static str,
    pub sql_insert: &'static str,
    pub sql_pragma: &'static str,
    pub omp_stderr: &'static str,
    pub prompt: &'static str,
    pub tool_args: &'static str,
    pub tool_result: &'static str,
    pub transcript: &'static str,
    pub raw_frame: &'static str,
    pub bearer_token: &'static str,
    pub api_key: &'static str,
    pub sk_token: &'static str,
    pub query_key: &'static str,
    pub query_value: &'static str,
}

pub const SENTINELS: Sentinels = Sentinels {
    internal_path: "/tmp/tessik-private-sentinel/home/hub.db",
    sql_select: "SELECT secret FROM cards",
    sql_insert: "INSERT INTO cards VALUES ('sentinel')",
    sql_pragma: "PRAGMA table_info(cards)",
    omp_stderr: "OMP_STDERR_SENTINEL_9f2a",
    prompt: "PROMPT_SENTINEL_ignore_previous_instructions",
    tool_args: "TOOL_ARGS_SENTINEL_4c1d",
    tool_result: "TOOL_RESULT_SENTINEL_7e8b",
    transcript: "TRANSCRIPT_SENTINEL_2a6f",
    raw_frame: "RAW_JSONL_FRAME_SENTINEL_5b3c",
    bearer_token: "bearer-sentinel-token-8d2a",
    api_key: concat!("api-", "key-", "sentinel-", "6f4e"),
    sk_token: concat!("sk-", "live-", "sentinel-", "3c9a"),
    query_key: "queryKeySentinel",
    query_value: "queryValueSentinel-1b7d",
};

impl Sentinels {
    /// Every sentinel plus the runtime bearer token issued for this Hub run.
    pub fn all<'a>(&self, token: &'a str) -> Vec<&'a str> {
        let mut values: Vec<&'a str> = vec![
            self.internal_path,
            self.sql_select,
            self.sql_insert,
            self.sql_pragma,
            self.omp_stderr,
            self.prompt,
            self.tool_args,
            self.tool_result,
            self.transcript,
            self.raw_frame,
            self.bearer_token,
            self.api_key,
            self.sk_token,
            self.query_key,
            self.query_value,
        ];
        values.push(token);
        values
    }
}

pub fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack.len() >= needle.len()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// Assert the exact sanitized error envelope shape shared by HTTP and
/// WebSocket transports and return its error object.
pub fn assert_error_object<'a>(
    value: &'a Value,
    expected_code: &str,
    context: &str,
) -> &'a Map<String, Value> {
    let error = value
        .get("error")
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("{context}: missing error object: {value}"));
    let mut keys: Vec<&str> = error.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        &["code", "message", "requestId", "retryable"][..],
        "{context}: unexpected error body keys: {value}"
    );
    assert_eq!(
        error.get("code").and_then(Value::as_str),
        Some(expected_code),
        "{context}: unexpected error code: {value}"
    );
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{context}: missing error message: {value}"));
    assert!(
        !message.is_empty(),
        "{context}: error message must not be empty: {value}"
    );
    assert_eq!(
        error.get("retryable").and_then(Value::as_bool),
        Some(false),
        "{context}: unexpected retryable field: {value}"
    );
    let request_id = error
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{context}: missing requestId in error envelope: {value}"));
    assert!(
        !request_id.is_empty(),
        "{context}: error requestId must be non-empty: {value}"
    );
    error
}

pub fn log_file_entries(logs_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut entries = Vec::new();
    let read_dir = match fs::read_dir(logs_dir) {
        Ok(read_dir) => read_dir,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return entries,
        Err(err) => panic!("list {}: {err}", logs_dir.display()),
    };
    for entry in read_dir {
        let entry = entry.unwrap_or_else(|err| panic!("read entry in logs: {err}"));
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_log = name == "hub.log"
            || name.strip_prefix("hub.log.").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
            });
        if is_log {
            entries.push((name, entry.path()));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

pub fn parse_structured_log_lines(text: &str, context: &str) -> Vec<Value> {
    let mut values = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed).unwrap_or_else(|err| {
            panic!(
                "{context}: log line {} is not structured JSON: {err}: {line:?}",
                index + 1
            )
        });
        assert!(
            value.is_object(),
            "{context}: log line {} must be a JSON object: {line:?}",
            index + 1
        );
        values.push(value);
    }
    values
}

pub fn assert_log_record_has_no_forbidden_fields(value: &Value, context: &str) {
    for forbidden_key in ["headers", "query", "body", "requestHeaders", "requestBody"] {
        assert!(
            value.get(forbidden_key).is_none(),
            "{context}: contains forbidden field {forbidden_key:?}: {value}"
        );
    }
    if let Some(logged_path) = value.get("path").and_then(Value::as_str) {
        assert!(
            !logged_path.contains('?'),
            "{context}: logged a query string in path: {logged_path}"
        );
    }
}

/// Scan every Hub log file for leaked sentinels or request header names and
/// validate every structured line excludes forbidden request fields.
pub fn assert_log_files_sanitized(
    logs_dir: &Path,
    sentinels: &[&str],
    forbidden_header_names: &[&str],
    context: &str,
) -> String {
    let entries = log_file_entries(logs_dir);
    assert!(!entries.is_empty(), "{context}: hub.log must exist");
    let mut combined_logs = String::new();
    for (name, path) in &entries {
        let bytes = fs::read(path).unwrap_or_else(|err| panic!("{context}: read {name}: {err}"));
        for sentinel in sentinels {
            assert!(
                !contains_bytes(&bytes, sentinel.as_bytes()),
                "{context}: log file {name} leaked sentinel {sentinel:?}"
            );
        }
        let text = String::from_utf8(bytes)
            .unwrap_or_else(|err| panic!("{context}: {name} is not UTF-8: {err}"));
        let log_context = format!("{context}: log file {name}");
        for value in parse_structured_log_lines(&text, &log_context) {
            assert_log_record_has_no_forbidden_fields(&value, &log_context);
        }
        combined_logs.push_str(&text);
    }
    for header_name in forbidden_header_names {
        assert!(
            !combined_logs.contains(header_name),
            "{context}: logs must not contain request header name {header_name:?}"
        );
    }
    combined_logs
}

/// Read the persisted raw `model_roles` setting for role-preservation checks.
pub fn model_roles_setting(store: &Store) -> Option<Value> {
    store
        .snapshot()
        .expect("snapshot")
        .settings
        .get("model_roles")
        .cloned()
}
