//! Shared helpers for `tessik-agent` integration tests.
//!
//! Each integration test binary links this module but uses only a subset of
//! the helpers, so unused-item warnings are suppressed module-wide.

#![allow(dead_code)]

use std::fmt;
use std::fs;
use std::process::Command;
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tessik_agent::rpc::connection::RpcConnection;
use tessik_agent::rpc::limits::RpcLimits;
use tessik_core::redaction::Redactor;
use tessik_core::{HostToolCall, HostToolHandler, HostToolRefusal, HostToolScope};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

struct CaptureVisitor {
    text: String,
}

impl Visit for CaptureVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        use std::fmt::Write as _;
        let _ = write!(self.text, "{}={:?} ", field.name(), value);
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        use std::fmt::Write as _;
        let _ = write!(self.text, "{}={} ", field.name(), value);
    }
}

struct CaptureSubscriber;

static CAPTURED: LazyLock<Mutex<String>> = LazyLock::new(|| Mutex::new(String::new()));
static CAPTURED_NOTIFY: LazyLock<Condvar> = LazyLock::new(Condvar::new);
static CAPTURE_INSTALL: LazyLock<()> = LazyLock::new(|| {
    let _ = tracing::subscriber::set_global_default(CaptureSubscriber);
});

/// Process-wide captured tracing events for this integration test binary.
pub fn captured_log() -> &'static Mutex<String> {
    &CAPTURED
}

/// Blocks on a condition variable until the captured tracing output contains
/// `needle`, returning a snapshot of the full capture. No polling or sleeps.
pub fn wait_for_captured_log_contains(timeout: Duration, needle: &str) -> String {
    let deadline = Instant::now() + timeout;
    let mut captured = captured_log().lock().expect("captured log lock");
    loop {
        if captured.contains(needle) {
            return captured.clone();
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!("timed out waiting for captured log to contain {needle:?}: {captured}");
        };
        let (next, _) = CAPTURED_NOTIFY
            .wait_timeout(captured, remaining)
            .expect("captured log wait");
        captured = next;
    }
}

/// Installs the process-wide tracing capture subscriber once.
pub fn install_trace_capture() {
    LazyLock::force(&CAPTURE_INSTALL);
}

impl Subscriber for CaptureSubscriber {
    fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _span: &Id, _values: &Record<'_>) {}

    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut visitor = CaptureVisitor {
            text: String::new(),
        };
        event.record(&mut visitor);
        if let Ok(mut captured) = captured_log().lock() {
            captured.push_str(&visitor.text);
            captured.push('\n');
        }
        CAPTURED_NOTIFY.notify_all();
    }

    fn enter(&self, _span: &Id) {}

    fn exit(&self, _span: &Id) {}
}

/// No-op host tool handler for Session open and event-stream tests.
pub struct NoopHandler {
    pub scope: HostToolScope,
}

impl HostToolHandler for NoopHandler {
    fn scope(&self) -> &HostToolScope {
        &self.scope
    }

    fn handle(&self, _call: &HostToolCall) -> Result<Value, HostToolRefusal> {
        Ok(json!({}))
    }
}

pub const TIMEOUT: Duration = Duration::from_secs(10);

// Raw OMP frame types that are not also contract event variant names.
// `model_changed` and `notice` share their contract tag by design; every
// other raw frame tag must never appear in a normalized event.
pub const RAW_ONLY_FRAME_TYPES: &[&str] = &[
    "message_end",
    "tool_execution_start",
    "tool_execution_update",
    "tool_execution_end",
    "prompt_result",
    "auto_compaction_start",
    "auto_compaction_end",
    "message_update",
    "message_start",
    "queue_update",
    "agent_start",
    "turn_start",
    "turn_end",
    "agent_end",
    "session_settled",
    "session_snapshot",
];

pub const CONTRACT_EVENT_TYPES: &[&str] = &[
    "user_message",
    "assistant_message",
    "tool_call_started",
    "tool_call_finished",
    "turn_failed",
    "context_compacted",
    "model_changed",
    "notice",
    "assistant_delta",
    "thinking_delta",
    "steering_updated",
    "session_status",
    "session_snapshot",
    "process_exited",
];

pub fn scenario_connection(
    scenario: &Value,
    limits: RpcLimits,
) -> (RpcConnection, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("scenario.json");
    fs::write(
        &path,
        serde_json::to_vec(scenario).expect("serialize scenario"),
    )
    .expect("write scenario");
    let mut command = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"));
    command.arg(&path).env_remove("TESSIK_OMP_STANDIN_SCENARIO");
    let connection =
        RpcConnection::spawn(command, limits, Redactor::default()).expect("spawn connection");
    (connection, dir)
}

pub fn recv_one(connection: &RpcConnection) -> Value {
    connection
        .recv_frame_timeout(TIMEOUT)
        .expect("recv frame")
        .expect("frame within timeout")
}
