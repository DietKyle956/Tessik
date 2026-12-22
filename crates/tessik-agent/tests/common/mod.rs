//! Shared helpers for `tessik-agent` integration tests.
//!
//! Each integration test binary links this module but uses only a subset of
//! the helpers, so unused-item warnings are suppressed module-wide.

#![allow(dead_code)]

use std::fs;
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};
use tessik_agent::rpc::connection::RpcConnection;
use tessik_agent::rpc::limits::RpcLimits;
use tessik_core::{HostToolCall, HostToolHandler, HostToolRefusal, HostToolScope};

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
    let connection = RpcConnection::spawn(command, limits).expect("spawn connection");
    (connection, dir)
}

pub fn recv_one(connection: &RpcConnection) -> Value {
    connection
        .recv_frame_timeout(TIMEOUT)
        .expect("recv frame")
        .expect("frame within timeout")
}
