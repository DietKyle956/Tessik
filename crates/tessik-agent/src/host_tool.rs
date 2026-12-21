//! Adapter host-tool bridge over the core gate (ADR 0004, 0007, 0008, 0011).
//!
//! Inbound `host_tool_call` frames are correlated strictly by their string
//! `id` (never `toolCallId`), bounded by pending count and per-call timeout,
//! and dispatched through [`HostToolHandler::dispatch`] on a worker thread so
//! a blocking handler never stalls the Session event loop. Results are sent
//! with [`RpcConnection::send_frame`](crate::rpc::connection::RpcConnection::send_frame)
//! to preserve the string correlation id and are redacted before leaving the
//! adapter. Arguments, results, and raw frames are never logged.

use std::collections::BTreeMap;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tessik_core::redaction::Redactor;
use tessik_core::{HostToolCall, HostToolHandler, HostToolRefusal, HostToolScope};

use crate::launch::SessionKind;
use crate::rpc::connection::RpcConnectionHandle;
use crate::rpc::limits::RpcLimits;
use crate::rpc::protocol::{HOST_TOOL_CANCEL_FRAME_TYPE, HOST_TOOL_RESULT_FRAME_TYPE};

/// Reason a pending host tool call was cancelled or dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostToolCancel {
    /// OMP sent `host_tool_cancel`.
    HostToolCancel,
    /// The active turn was aborted.
    TurnAbort,
    /// The Session was disposed.
    Disposed,
    /// The OMP child exited or its transport reached a terminal failure.
    ChildExited,
}

/// Alias spelling out that [`HostToolCancel`] is a cancellation reason.
pub type HostToolCancelReason = HostToolCancel;

impl fmt::Display for HostToolCancel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HostToolCancel => formatter.write_str("host tool cancel"),
            Self::TurnAbort => formatter.write_str("turn abort"),
            Self::Disposed => formatter.write_str("session disposed"),
            Self::ChildExited => formatter.write_str("child exited"),
        }
    }
}

/// Typed, payload-free adapter failure for one host tool call.
///
/// Variants carry only stable codes and cancellation reasons; arguments,
/// results, raw frames, and secrets never enter this type, its `Debug`, or its
/// `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostToolFailure {
    /// The pending-call bound was reached before this call could be tracked.
    TooManyPending,
    /// The per-call deadline expired before the handler completed.
    Timeout,
    /// The pending call was cancelled or dropped before completion.
    Cancelled { reason: HostToolCancel },
    /// The inbound frame was malformed.
    InvalidCall,
    /// The core gate, policy, or profile scope refused the call.
    Refused { code: String },
    /// The handler panicked while executing the call.
    HandlerPanicked,
}

impl HostToolFailure {
    fn code(&self) -> &str {
        match self {
            Self::TooManyPending => "too_many_pending",
            Self::Timeout => "host_tool_timeout",
            Self::Cancelled { .. } => "cancelled",
            Self::InvalidCall => "invalid_call",
            Self::Refused { code } => code.as_str(),
            Self::HandlerPanicked => "handler_panicked",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::TooManyPending => "too many pending host tool calls".to_string(),
            Self::Timeout => "host tool call timed out".to_string(),
            Self::Cancelled { reason } => format!("host tool call cancelled: {reason}"),
            Self::InvalidCall => "invalid host tool call".to_string(),
            Self::Refused { .. } => "host tool call refused".to_string(),
            Self::HandlerPanicked => "host tool handler panicked".to_string(),
        }
    }
}

impl fmt::Display for HostToolFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message())
    }
}

impl std::error::Error for HostToolFailure {}

struct PendingCall {
    tool_call_id: Option<String>,
    deadline: Instant,
}

struct BridgeState {
    pending: BTreeMap<String, PendingCall>,
    failures: Vec<HostToolFailure>,
}

/// Per-Session host tool bridge shared between the event loop and workers.
pub(crate) struct HostToolBridge {
    handler: Arc<dyn HostToolHandler>,
    redactor: Redactor,
    expected_kind: SessionKind,
    max_pending: usize,
    call_timeout: Duration,
    state: Mutex<BridgeState>,
}

impl HostToolBridge {
    pub(crate) fn new(
        handler: Arc<dyn HostToolHandler>,
        redactor: Redactor,
        expected_kind: SessionKind,
        limits: &RpcLimits,
    ) -> Self {
        Self {
            handler,
            redactor,
            expected_kind,
            max_pending: limits.max_pending_host_tool_calls,
            call_timeout: limits.host_tool_call_timeout,
            state: Mutex::new(BridgeState {
                pending: BTreeMap::new(),
                failures: Vec::new(),
            }),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, BridgeState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn push_failure(&self, failure: HostToolFailure) {
        self.lock_state().failures.push(failure);
    }

    pub(crate) fn pending_count(&self) -> usize {
        self.lock_state().pending.len()
    }

    pub(crate) fn take_failures(&self) -> Vec<HostToolFailure> {
        std::mem::take(&mut self.lock_state().failures)
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.lock_state()
            .pending
            .values()
            .map(|entry| entry.deadline)
            .min()
    }

    fn scope_matches_profile(&self) -> bool {
        matches!(
            (self.expected_kind, self.handler.scope()),
            (SessionKind::Mind, HostToolScope::Mind)
                | (SessionKind::Drone, HostToolScope::Drone { .. })
        )
    }

    fn reserve(&self, call: &HostToolCall, deadline: Instant) -> Result<(), HostToolFailure> {
        let mut state = self.lock_state();
        if state.pending.len() >= self.max_pending {
            return Err(HostToolFailure::TooManyPending);
        }
        if state.pending.contains_key(&call.id) {
            return Err(HostToolFailure::Refused {
                code: "duplicate_pending_call".to_string(),
            });
        }
        state.pending.insert(
            call.id.clone(),
            PendingCall {
                tool_call_id: call.tool_call_id.clone(),
                deadline,
            },
        );
        Ok(())
    }

    fn take_pending(&self, id: &str) -> Option<PendingCall> {
        self.lock_state().pending.remove(id)
    }

    fn complete_pending(&self, id: &str, failure: Option<HostToolFailure>) -> Option<PendingCall> {
        let mut state = self.lock_state();
        let entry = state.pending.remove(id)?;
        if let Some(failure) = failure {
            state.failures.push(failure);
        }
        Some(entry)
    }

    fn is_pending(&self, id: &str) -> bool {
        self.lock_state().pending.contains_key(id)
    }

    pub(crate) fn submit_frame(self: &Arc<Self>, frame: &Value, connection: &RpcConnectionHandle) {
        let parsed = parse_host_tool_call_frame(frame);
        let call = match parsed.result {
            Ok(call) => call,
            Err(failure) => {
                self.push_failure(failure.clone());
                if let Some(id) = parsed.usable_id {
                    let result = build_failure_result_frame(
                        &id,
                        parsed.tool_call_id.as_deref(),
                        &failure,
                        &self.redactor,
                    );
                    let _ = connection.send_frame(result);
                }
                return;
            }
        };

        if !self.scope_matches_profile() {
            let failure = HostToolFailure::Refused {
                code: "handler_scope_mismatch".to_string(),
            };
            self.push_failure(failure.clone());
            let result = build_failure_result_frame(
                &call.id,
                call.tool_call_id.as_deref(),
                &failure,
                &self.redactor,
            );
            let _ = connection.send_frame(result);
            return;
        }

        let now = Instant::now();
        let deadline = now.checked_add(self.call_timeout).unwrap_or(now);
        if let Err(failure) = self.reserve(&call, deadline) {
            self.push_failure(failure.clone());
            let result = build_failure_result_frame(
                &call.id,
                call.tool_call_id.as_deref(),
                &failure,
                &self.redactor,
            );
            let _ = connection.send_frame(result);
            return;
        }

        let bridge = Arc::clone(self);
        let worker_connection = connection.clone();
        let worker_call = call.clone();
        let spawned = thread::Builder::new()
            .name("tessik-host-tool".to_string())
            .spawn(move || {
                bridge.run_worker(worker_call, worker_connection);
            });
        if spawned.is_err()
            && let Some(entry) = self.take_pending(&call.id)
        {
            let failure = HostToolFailure::HandlerPanicked;
            self.push_failure(failure.clone());
            let result = build_failure_result_frame(
                &call.id,
                entry.tool_call_id.as_deref(),
                &failure,
                &self.redactor,
            );
            let _ = connection.send_frame(result);
        }
    }

    fn run_worker(&self, call: HostToolCall, connection: RpcConnectionHandle) {
        if !self.is_pending(&call.id) {
            return;
        }
        let outcome = catch_unwind(AssertUnwindSafe(|| self.handler.dispatch(&call, None)));
        match outcome {
            Ok(Ok(value)) => {
                let Some(entry) = self.complete_pending(&call.id, None) else {
                    return;
                };
                let result = build_success_result_frame(
                    &call.id,
                    entry.tool_call_id.as_deref(),
                    &value,
                    &self.redactor,
                );
                let _ = connection.send_frame(result);
            }
            Ok(Err(refusal)) => {
                let failure = HostToolFailure::Refused {
                    code: refusal.code.clone(),
                };
                let Some(entry) = self.complete_pending(&call.id, Some(failure)) else {
                    return;
                };
                let result = build_refusal_result_frame(
                    &call.id,
                    entry.tool_call_id.as_deref(),
                    &refusal,
                    &self.redactor,
                );
                let _ = connection.send_frame(result);
            }
            Err(_) => {
                let failure = HostToolFailure::HandlerPanicked;
                let Some(entry) = self.complete_pending(&call.id, Some(failure.clone())) else {
                    return;
                };
                let result = build_failure_result_frame(
                    &call.id,
                    entry.tool_call_id.as_deref(),
                    &failure,
                    &self.redactor,
                );
                let _ = connection.send_frame(result);
            }
        }
    }

    pub(crate) fn expire_due(&self, now: Instant, connection: &RpcConnectionHandle) -> usize {
        let due = {
            let mut state = self.lock_state();
            let due_ids: Vec<String> = state
                .pending
                .iter()
                .filter(|(_, entry)| entry.deadline <= now)
                .map(|(id, _)| id.clone())
                .collect();
            let mut due = Vec::with_capacity(due_ids.len());
            for id in due_ids {
                if let Some(entry) = state.pending.remove(&id) {
                    state.failures.push(HostToolFailure::Timeout);
                    due.push((id, entry));
                }
            }
            due
        };
        let count = due.len();
        for (id, entry) in due {
            let failure = HostToolFailure::Timeout;
            let result = build_failure_result_frame(
                &id,
                entry.tool_call_id.as_deref(),
                &failure,
                &self.redactor,
            );
            let _ = connection.send_frame(result);
        }
        count
    }

    pub(crate) fn handle_cancel_frame(&self, frame: &Value) {
        let frame_type = frame.get("type").and_then(Value::as_str);
        if frame_type != Some(HOST_TOOL_CANCEL_FRAME_TYPE) {
            return;
        }
        let Some(id) = frame
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let mut state = self.lock_state();
        if state.pending.remove(id).is_some() {
            state.failures.push(HostToolFailure::Cancelled {
                reason: HostToolCancel::HostToolCancel,
            });
        }
    }

    pub(crate) fn cancel_all(&self, reason: HostToolCancel) -> usize {
        let mut state = self.lock_state();
        let count = state.pending.len();
        if count > 0 {
            state.pending.clear();
            state
                .failures
                .extend((0..count).map(|_| HostToolFailure::Cancelled { reason }));
        }
        count
    }
}

struct ParsedHostToolCall {
    usable_id: Option<String>,
    tool_call_id: Option<String>,
    result: Result<HostToolCall, HostToolFailure>,
}

fn parse_host_tool_call_frame(frame: &Value) -> ParsedHostToolCall {
    let Some(object) = frame.as_object() else {
        return ParsedHostToolCall {
            usable_id: None,
            tool_call_id: None,
            result: Err(HostToolFailure::InvalidCall),
        };
    };
    let usable_id = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let tool_call_id = match object.get("toolCallId") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => {
            return ParsedHostToolCall {
                usable_id,
                tool_call_id: None,
                result: Err(HostToolFailure::InvalidCall),
            };
        }
    };
    let result = parse_call_fields(object, tool_call_id.clone());
    ParsedHostToolCall {
        usable_id,
        tool_call_id,
        result,
    }
}

fn parse_call_fields(
    object: &Map<String, Value>,
    tool_call_id: Option<String>,
) -> Result<HostToolCall, HostToolFailure> {
    let Some(id) = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return Err(HostToolFailure::InvalidCall);
    };
    let Some(tool_name) = object
        .get("toolName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
    else {
        return Err(HostToolFailure::InvalidCall);
    };
    let Some(arguments) = object.get("arguments") else {
        return Err(HostToolFailure::InvalidCall);
    };
    Ok(HostToolCall {
        id: id.to_string(),
        tool_call_id,
        tool_name: tool_name.to_string(),
        arguments: arguments.clone(),
    })
}

fn result_frame(call_id: &str, tool_call_id: Option<&str>, text: String, is_error: bool) -> Value {
    let mut frame = Map::new();
    frame.insert(
        "type".to_string(),
        Value::String(HOST_TOOL_RESULT_FRAME_TYPE.to_string()),
    );
    frame.insert("id".to_string(), Value::String(call_id.to_string()));
    if let Some(tool_call_id) = tool_call_id {
        frame.insert(
            "toolCallId".to_string(),
            Value::String(tool_call_id.to_string()),
        );
    }
    if is_error {
        frame.insert("isError".to_string(), Value::Bool(true));
    }
    frame.insert(
        "content".to_string(),
        json!([{"type": "text", "text": text}]),
    );
    Value::Object(frame)
}

fn build_success_result_frame(
    call_id: &str,
    tool_call_id: Option<&str>,
    value: &Value,
    redactor: &Redactor,
) -> Value {
    let raw = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
    let text = redactor.redact(&raw);
    result_frame(call_id, tool_call_id, text, false)
}

fn build_refusal_result_frame(
    call_id: &str,
    tool_call_id: Option<&str>,
    refusal: &HostToolRefusal,
    redactor: &Redactor,
) -> Value {
    let raw = serde_json::to_string(&json!({
        "code": refusal.code,
        "message": refusal.message,
    }))
    .unwrap_or_else(|_| {
        "{\"code\":\"refused\",\"message\":\"host tool call refused\"}".to_string()
    });
    let text = redactor.redact(&raw);
    result_frame(call_id, tool_call_id, text, true)
}

fn build_failure_result_frame(
    call_id: &str,
    tool_call_id: Option<&str>,
    failure: &HostToolFailure,
    redactor: &Redactor,
) -> Value {
    let raw = serde_json::to_string(&json!({
        "code": failure.code(),
        "message": failure.message(),
    }))
    .unwrap_or_else(|_| {
        "{\"code\":\"refused\",\"message\":\"host tool call refused\"}".to_string()
    });
    let text = redactor.redact(&raw);
    result_frame(call_id, tool_call_id, text, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingHandler {
        scope: HostToolScope,
        calls: AtomicUsize,
    }

    impl HostToolHandler for CountingHandler {
        fn scope(&self) -> &HostToolScope {
            &self.scope
        }

        fn handle(&self, _call: &HostToolCall) -> Result<Value, HostToolRefusal> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"ok": true}))
        }
    }

    fn bridge(kind: SessionKind, handler: Arc<dyn HostToolHandler>) -> HostToolBridge {
        HostToolBridge::new(
            handler,
            Redactor::default(),
            kind,
            &RpcLimits {
                max_pending_host_tool_calls: 2,
                host_tool_call_timeout: Duration::from_millis(50),
                ..RpcLimits::default()
            },
        )
    }

    #[test]
    fn parse_requires_correlation_id_tool_name_and_arguments() {
        let valid = parse_host_tool_call_frame(&json!({
            "type": "host_tool_call",
            "id": "call-1",
            "toolName": "read_guidance",
            "arguments": null,
            "extra": {"ignored": true},
        }));
        assert!(valid.usable_id.as_deref() == Some("call-1"));
        let call = valid.result.expect("valid call");
        assert_eq!(call.id, "call-1");
        assert_eq!(call.tool_name, "read_guidance");
        assert_eq!(call.arguments, Value::Null);

        for frame in [
            json!({"type": "host_tool_call", "id": "call-1", "arguments": {}}),
            json!({"type": "host_tool_call", "id": "call-1", "toolName": "", "arguments": {}}),
            json!({"type": "host_tool_call", "id": "call-1", "toolName": "t"}),
        ] {
            let parsed = parse_host_tool_call_frame(&frame);
            assert_eq!(parsed.usable_id.as_deref(), Some("call-1"));
            assert_eq!(parsed.result, Err(HostToolFailure::InvalidCall));
        }
        let missing_id = parse_host_tool_call_frame(&json!({
            "type": "host_tool_call",
            "toolCallId": "tool-call-1",
            "toolName": "read_guidance",
            "arguments": {},
        }));
        assert!(missing_id.usable_id.is_none());
        assert_eq!(missing_id.result, Err(HostToolFailure::InvalidCall));
    }

    #[test]
    fn failure_display_is_payload_free() {
        let failures = [
            HostToolFailure::TooManyPending,
            HostToolFailure::Timeout,
            HostToolFailure::Cancelled {
                reason: HostToolCancel::TurnAbort,
            },
            HostToolFailure::InvalidCall,
            HostToolFailure::Refused {
                code: "unauthorized_tool".to_string(),
            },
            HostToolFailure::HandlerPanicked,
        ];
        for failure in failures {
            let rendered = format!("{failure} {failure:?}");
            assert!(!rendered.contains("secret"));
            assert!(!rendered.contains("argument"));
        }
    }

    #[test]
    fn scope_kind_must_match_profile() {
        let handler: Arc<dyn HostToolHandler> = Arc::new(CountingHandler {
            scope: HostToolScope::Drone {
                task_id: "task-1".to_string(),
                drone_id: "drone-1".to_string(),
            },
            calls: AtomicUsize::new(0),
        });
        let bridge = bridge(SessionKind::Mind, handler);
        assert!(!bridge.scope_matches_profile());
    }
}
