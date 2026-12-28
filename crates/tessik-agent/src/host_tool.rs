//! Adapter host-tool bridge over the core gate (ADR 0004, 0007, 0008, 0011).
//!
//! Inbound `host_tool_call` frames are correlated strictly by their string
//! `id` (never `toolCallId`), bounded by pending count, active worker count,
//! and per-call timeout, and dispatched through the free
//! [`tessik_core::dispatch_host_tool`] gate function on a worker thread so a
//! blocking handler never stalls the Session event loop. Results are sent with
//! [`RpcConnection::send_frame`](crate::rpc::connection::RpcConnection::send_frame)
//! to preserve the string correlation id and are redacted before leaving the
//! adapter. Success results carry serialized JSON text; refusals and failures
//! carry one plain `<code>: <message>` text block with `isError: true`.
//! Arguments, results, and raw frames are never logged.

use std::collections::BTreeMap;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(test)]
use std::sync::Condvar;

use serde_json::{Map, Value, json};
use tessik_core::redaction::Redactor;
use tessik_core::secret::Secret;
use tessik_core::{
    HostToolCall, HostToolHandler, HostToolRefusal, HostToolRefusalCode, HostToolScope,
    dispatch_host_tool,
};

use crate::rpc::connection::RpcConnectionHandle;
use crate::rpc::error::RpcFailure;
use crate::rpc::limits::RpcLimits;
use crate::rpc::protocol::{
    HOST_TOOL_CALL_FRAME_TYPE, HOST_TOOL_CANCEL_FRAME_TYPE, HOST_TOOL_RESULT_FRAME_TYPE,
};
use tessik_contract::SessionKind;

/// Reason a pending host tool call was cancelled or dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostToolCancelReason {
    /// OMP sent `host_tool_cancel`.
    HostToolCancel,
    /// The active turn was aborted.
    TurnAbort,
    /// The Session was disposed.
    Disposed,
    /// The OMP child exited or its transport reached a terminal failure.
    ChildExited,
}

impl fmt::Display for HostToolCancelReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HostToolCancel => formatter.write_str("host tool cancel"),
            Self::TurnAbort => formatter.write_str("turn abort"),
            Self::Disposed => formatter.write_str("session disposed"),
            Self::ChildExited => formatter.write_str("child exited"),
        }
    }
}

/// Stable machine-readable adapter error codes for one host tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostToolErrorCode {
    /// A call with the same correlation id is already pending.
    DuplicatePendingCall,
    /// The handler's stamped scope does not match the Session kind.
    HandlerScopeMismatch,
    /// The inbound `host_tool_call` frame failed strict validation.
    InvalidCall,
    /// The pending-call or active-worker bound was reached.
    TooManyPending,
    /// The per-call deadline expired before the handler completed.
    Timeout,
    /// The pending call was cancelled or dropped before completion.
    Cancelled,
    /// The handler panicked while executing the call.
    HandlerPanicked,
    /// The worker thread could not be spawned.
    WorkerSpawnFailed,
    /// The result frame could not be delivered to the connection.
    DeliveryFailed,
}

impl HostToolErrorCode {
    /// Stable snake_case wire code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DuplicatePendingCall => "duplicate_pending_call",
            Self::HandlerScopeMismatch => "handler_scope_mismatch",
            Self::InvalidCall => "invalid_call",
            Self::TooManyPending => "too_many_pending",
            Self::Timeout => "host_tool_timeout",
            Self::Cancelled => "cancelled",
            Self::HandlerPanicked => "handler_panicked",
            Self::WorkerSpawnFailed => "worker_spawn_failed",
            Self::DeliveryFailed => "delivery_failed",
        }
    }
}

impl fmt::Display for HostToolErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Typed, payload-free adapter failure for one host tool call.
///
/// Variants carry only stable codes, correlation ids, cancellation reasons,
/// and typed RPC failures; arguments, results, raw frames, and secrets never
/// enter this type, its `Debug`, or its `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostToolFailure {
    /// The pending-call or active-worker bound was reached.
    TooManyPending,
    /// The per-call deadline expired before the handler completed.
    Timeout,
    /// The pending call was cancelled or dropped before completion.
    Cancelled { reason: HostToolCancelReason },
    /// The inbound frame was malformed or carried unknown fields.
    InvalidCall,
    /// A call with the same correlation id was already pending.
    DuplicatePendingCall,
    /// The handler's stamped scope did not match the Session kind.
    HandlerScopeMismatch,
    /// The core gate, policy, or catalog refused the call.
    Refused { code: HostToolRefusalCode },
    /// The handler panicked while executing the call.
    HandlerPanicked,
    /// The worker thread could not be spawned.
    WorkerSpawnFailed { call_id: String },
    /// Sending the result frame to the connection failed.
    DeliveryFailed {
        call_id: String,
        failure: RpcFailure,
    },
}

impl HostToolFailure {
    /// Stable snake_case wire code for this failure.
    pub fn code(&self) -> &'static str {
        match self {
            Self::TooManyPending => HostToolErrorCode::TooManyPending.as_str(),
            Self::Timeout => HostToolErrorCode::Timeout.as_str(),
            Self::Cancelled { .. } => HostToolErrorCode::Cancelled.as_str(),
            Self::InvalidCall => HostToolErrorCode::InvalidCall.as_str(),
            Self::DuplicatePendingCall => HostToolErrorCode::DuplicatePendingCall.as_str(),
            Self::HandlerScopeMismatch => HostToolErrorCode::HandlerScopeMismatch.as_str(),
            Self::Refused { code } => code.as_str(),
            Self::HandlerPanicked => HostToolErrorCode::HandlerPanicked.as_str(),
            Self::WorkerSpawnFailed { .. } => HostToolErrorCode::WorkerSpawnFailed.as_str(),
            Self::DeliveryFailed { .. } => HostToolErrorCode::DeliveryFailed.as_str(),
        }
    }

    fn message(&self) -> String {
        match self {
            Self::TooManyPending => "too many pending host tool calls".to_string(),
            Self::Timeout => "host tool call timed out".to_string(),
            Self::Cancelled { reason } => format!("host tool call cancelled: {reason}"),
            Self::InvalidCall => "invalid host tool call".to_string(),
            Self::DuplicatePendingCall => "duplicate pending host tool call".to_string(),
            Self::HandlerScopeMismatch => {
                "host tool handler scope does not match Session kind".to_string()
            }
            Self::Refused { .. } => "host tool call refused".to_string(),
            Self::HandlerPanicked => "host tool handler panicked".to_string(),
            Self::WorkerSpawnFailed { .. } => "host tool worker failed to spawn".to_string(),
            Self::DeliveryFailed { failure, .. } => {
                format!("host tool result delivery failed: {failure}")
            }
        }
    }
}

impl fmt::Display for HostToolFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message())
    }
}

impl std::error::Error for HostToolFailure {}

/// Frame sink used by the bridge to send `host_tool_result` frames.
pub(crate) trait HostToolResultSink: Send + Sync {
    /// Send one pre-built result frame.
    fn send_frame(&self, frame: Value) -> Result<(), RpcFailure>;
}

impl HostToolResultSink for RpcConnectionHandle {
    fn send_frame(&self, frame: Value) -> Result<(), RpcFailure> {
        RpcConnectionHandle::send_frame(self, frame)
    }
}

struct PendingCall {
    token: u64,
    tool_call_id: Option<String>,
    deadline: Instant,
}

struct BridgeState {
    pending: BTreeMap<String, PendingCall>,
    next_token: u64,
    active_workers: usize,
    failures: Vec<HostToolFailure>,
}

/// Per-Session host tool bridge shared between the event loop and workers.
pub(crate) struct HostToolBridge {
    handler: Arc<dyn HostToolHandler>,
    redactor: Mutex<Redactor>,
    expected_kind: SessionKind,
    max_pending: usize,
    call_timeout: Duration,
    state: Mutex<BridgeState>,
    #[cfg(test)]
    worker_changed: Condvar,
}

struct WorkerGuard<'a> {
    bridge: &'a HostToolBridge,
}

impl Drop for WorkerGuard<'_> {
    fn drop(&mut self) {
        self.bridge.release_worker_slot();
    }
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
            redactor: Mutex::new(redactor),
            expected_kind,
            max_pending: limits.max_pending_host_tool_calls,
            call_timeout: limits.host_tool_call_timeout,
            state: Mutex::new(BridgeState {
                pending: BTreeMap::new(),
                next_token: 0,
                active_workers: 0,
                failures: Vec::new(),
            }),
            #[cfg(test)]
            worker_changed: Condvar::new(),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, BridgeState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Register a provider secret so later host tool results redact it.
    pub(crate) fn register_secret(&self, secret: Secret) {
        self.redactor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .register_secret(secret);
    }

    fn push_failure(&self, failure: HostToolFailure) {
        self.lock_state().failures.push(failure);
    }

    pub(crate) fn pending_count(&self) -> usize {
        self.lock_state().pending.len()
    }

    #[cfg(test)]
    fn active_worker_count(&self) -> usize {
        self.lock_state().active_workers
    }

    #[cfg(test)]
    fn wait_for_active_workers(&self, expected: usize) {
        let mut state = self.lock_state();
        while state.active_workers != expected {
            state = self
                .worker_changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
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

    fn reserve(&self, call: &HostToolCall, deadline: Instant) -> Result<u64, HostToolFailure> {
        let mut state = self.lock_state();
        if state.pending.len() >= self.max_pending || state.active_workers >= self.max_pending {
            return Err(HostToolFailure::TooManyPending);
        }
        if state.pending.contains_key(&call.id) {
            return Err(HostToolFailure::DuplicatePendingCall);
        }
        let token = state.next_token;
        state.next_token = state.next_token.wrapping_add(1);
        state.pending.insert(
            call.id.clone(),
            PendingCall {
                token,
                tool_call_id: call.tool_call_id.clone(),
                deadline,
            },
        );
        state.active_workers += 1;
        Ok(token)
    }

    fn release_worker_slot(&self) {
        let mut state = self.lock_state();
        state.active_workers = state.active_workers.saturating_sub(1);
        #[cfg(test)]
        self.worker_changed.notify_all();
    }

    fn take_pending(&self, id: &str, token: u64) -> Option<PendingCall> {
        let mut state = self.lock_state();
        let entry = state.pending.get(id)?;
        if entry.token != token {
            return None;
        }
        state.pending.remove(id)
    }

    fn complete_pending(
        &self,
        id: &str,
        token: u64,
        failure: Option<HostToolFailure>,
    ) -> Option<PendingCall> {
        let mut state = self.lock_state();
        let entry = state.pending.get(id)?;
        if entry.token != token {
            return None;
        }
        let entry = state.pending.remove(id)?;
        if let Some(failure) = failure {
            state.failures.push(failure);
        }
        Some(entry)
    }

    fn is_pending(&self, id: &str, token: u64) -> bool {
        self.lock_state()
            .pending
            .get(id)
            .is_some_and(|entry| entry.token == token)
    }

    pub(crate) fn submit_frame<S>(self: &Arc<Self>, frame: &Value, connection: &S)
    where
        S: HostToolResultSink + Clone + 'static,
    {
        let parsed = parse_host_tool_call_frame(frame);
        let call = match parsed.result {
            Ok(call) => call,
            Err(failure) => {
                self.push_failure(failure.clone());
                if let Some(id) = parsed.usable_id {
                    self.send_result_frame(
                        &id,
                        parsed.tool_call_id.as_deref(),
                        ResultBody::Failure(&failure),
                        connection,
                    );
                }
                return;
            }
        };

        if !self.scope_matches_profile() {
            let failure = HostToolFailure::HandlerScopeMismatch;
            self.push_failure(failure.clone());
            self.send_result_frame(
                &call.id,
                call.tool_call_id.as_deref(),
                ResultBody::Failure(&failure),
                connection,
            );
            return;
        }

        let now = Instant::now();
        let deadline = now.checked_add(self.call_timeout).unwrap_or(now);
        let token = match self.reserve(&call, deadline) {
            Ok(token) => token,
            Err(failure) => {
                self.push_failure(failure.clone());
                self.send_result_frame(
                    &call.id,
                    call.tool_call_id.as_deref(),
                    ResultBody::Failure(&failure),
                    connection,
                );
                return;
            }
        };

        let bridge = Arc::clone(self);
        let worker_connection = connection.clone();
        let worker_call = call.clone();
        let spawned = thread::Builder::new()
            .name("tessik-host-tool".to_string())
            .spawn(move || {
                let _guard = WorkerGuard { bridge: &bridge };
                bridge.run_worker(worker_call, token, &worker_connection);
            });
        if spawned.is_err() {
            let failure = HostToolFailure::WorkerSpawnFailed {
                call_id: call.id.clone(),
            };
            let entry = self.take_pending(&call.id, token);
            self.release_worker_slot();
            self.push_failure(failure.clone());
            if let Some(entry) = entry {
                self.send_result_frame(
                    &call.id,
                    entry.tool_call_id.as_deref(),
                    ResultBody::Failure(&failure),
                    connection,
                );
            }
        }
    }

    fn run_worker<S: HostToolResultSink>(&self, call: HostToolCall, token: u64, connection: &S) {
        if !self.is_pending(&call.id, token) {
            return;
        }
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            dispatch_host_tool(self.handler.as_ref(), &call, None)
        }));
        match outcome {
            Ok(Ok(value)) => {
                let Some(entry) = self.complete_pending(&call.id, token, None) else {
                    return;
                };
                self.send_result_frame(
                    &call.id,
                    entry.tool_call_id.as_deref(),
                    ResultBody::Success(&value),
                    connection,
                );
            }
            Ok(Err(refusal)) => {
                let failure = HostToolFailure::Refused { code: refusal.code };
                let Some(entry) = self.complete_pending(&call.id, token, Some(failure)) else {
                    return;
                };
                self.send_result_frame(
                    &call.id,
                    entry.tool_call_id.as_deref(),
                    ResultBody::Refusal(&refusal),
                    connection,
                );
            }
            Err(_) => {
                let failure = HostToolFailure::HandlerPanicked;
                let Some(entry) = self.complete_pending(&call.id, token, Some(failure.clone()))
                else {
                    return;
                };
                self.send_result_frame(
                    &call.id,
                    entry.tool_call_id.as_deref(),
                    ResultBody::Failure(&failure),
                    connection,
                );
            }
        }
    }

    pub(crate) fn expire_due<S: HostToolResultSink>(&self, now: Instant, connection: &S) -> usize {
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
            self.send_result_frame(
                &id,
                entry.tool_call_id.as_deref(),
                ResultBody::Failure(&failure),
                connection,
            );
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
                reason: HostToolCancelReason::HostToolCancel,
            });
        }
    }

    pub(crate) fn cancel_all(&self, reason: HostToolCancelReason) -> usize {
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

    fn send_result_frame<S: HostToolResultSink + ?Sized>(
        &self,
        call_id: &str,
        tool_call_id: Option<&str>,
        body: ResultBody<'_>,
        connection: &S,
    ) {
        let frame = {
            let redactor = self
                .redactor
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            build_result_frame(call_id, tool_call_id, body, &redactor)
        };
        if let Err(failure) = connection.send_frame(frame) {
            self.push_failure(HostToolFailure::DeliveryFailed {
                call_id: call_id.to_string(),
                failure,
            });
        }
    }
}

struct ParsedHostToolCall {
    usable_id: Option<String>,
    tool_call_id: Option<String>,
    result: Result<HostToolCall, HostToolFailure>,
}

const ALLOWED_CALL_FIELDS: &[&str] = &["type", "id", "toolCallId", "toolName", "arguments"];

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
    if object
        .keys()
        .any(|key| !ALLOWED_CALL_FIELDS.contains(&key.as_str()))
        || object.get("type").and_then(Value::as_str) != Some(HOST_TOOL_CALL_FRAME_TYPE)
    {
        return ParsedHostToolCall {
            usable_id,
            tool_call_id,
            result: Err(HostToolFailure::InvalidCall),
        };
    }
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

enum ResultBody<'a> {
    Success(&'a Value),
    Refusal(&'a HostToolRefusal),
    Failure(&'a HostToolFailure),
}

fn build_result_frame(
    call_id: &str,
    tool_call_id: Option<&str>,
    body: ResultBody<'_>,
    redactor: &Redactor,
) -> Value {
    let (text, is_error) = match body {
        ResultBody::Success(value) => {
            let raw = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
            (redactor.redact(&raw), false)
        }
        ResultBody::Refusal(refusal) => (
            redactor.redact(&format!("{}: {}", refusal.code.as_str(), refusal.message)),
            true,
        ),
        ResultBody::Failure(failure) => (
            redactor.redact(&format!("{}: {}", failure.code(), failure.message())),
            true,
        ),
    };
    result_frame(call_id, tool_call_id, text, is_error)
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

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

    #[derive(Clone)]
    struct RecordingSink {
        frames: Arc<Mutex<Vec<Value>>>,
        failure: Option<RpcFailure>,
    }

    impl RecordingSink {
        fn new() -> Self {
            Self {
                frames: Arc::new(Mutex::new(Vec::new())),
                failure: None,
            }
        }

        fn failing(failure: RpcFailure) -> Self {
            Self {
                frames: Arc::new(Mutex::new(Vec::new())),
                failure: Some(failure),
            }
        }

        fn frames(&self) -> Vec<Value> {
            self.frames.lock().expect("frames lock").clone()
        }
    }

    impl HostToolResultSink for RecordingSink {
        fn send_frame(&self, frame: Value) -> Result<(), RpcFailure> {
            self.frames.lock().expect("frames lock").push(frame);
            match &self.failure {
                Some(failure) => Err(failure.clone()),
                None => Ok(()),
            }
        }
    }

    struct Gate {
        open: Mutex<bool>,
        condvar: Condvar,
    }

    impl Gate {
        fn new() -> Self {
            Self {
                open: Mutex::new(false),
                condvar: Condvar::new(),
            }
        }

        fn release(&self) {
            let mut open = self.open.lock().expect("gate lock");
            *open = true;
            drop(open);
            self.condvar.notify_all();
        }

        fn wait(&self) {
            let mut open = self.open.lock().expect("gate lock");
            while !*open {
                open = self.condvar.wait(open).expect("gate wait");
            }
        }
    }

    struct BlockingHandler {
        scope: HostToolScope,
        gate: Arc<Gate>,
        calls: Arc<AtomicUsize>,
        started: mpsc::Sender<String>,
    }

    impl HostToolHandler for BlockingHandler {
        fn scope(&self) -> &HostToolScope {
            &self.scope
        }

        fn handle(&self, call: &HostToolCall) -> Result<Value, HostToolRefusal> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let _ = self.started.send(call.id.clone());
            self.gate.wait();
            Ok(json!({"id": call.id}))
        }
    }

    struct SequencedBlockingHandler {
        scope: HostToolScope,
        gates: Vec<Arc<Gate>>,
        next_index: AtomicUsize,
        started: mpsc::Sender<(String, usize)>,
    }

    impl HostToolHandler for SequencedBlockingHandler {
        fn scope(&self) -> &HostToolScope {
            &self.scope
        }

        fn handle(&self, call: &HostToolCall) -> Result<Value, HostToolRefusal> {
            let index = self.next_index.fetch_add(1, Ordering::SeqCst);
            let _ = self.started.send((call.id.clone(), index));
            self.gates[index].wait();
            Ok(json!({"attempt": index, "id": call.id}))
        }
    }

    struct PanickingHandler {
        scope: HostToolScope,
    }

    impl HostToolHandler for PanickingHandler {
        fn scope(&self) -> &HostToolScope {
            &self.scope
        }

        fn handle(&self, _call: &HostToolCall) -> Result<Value, HostToolRefusal> {
            panic!("handler panic")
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

    fn limits_with_max(max: usize) -> RpcLimits {
        RpcLimits {
            max_pending_host_tool_calls: max,
            host_tool_call_timeout: Duration::from_secs(30),
            ..RpcLimits::default()
        }
    }

    fn call_frame(id: &str) -> Value {
        json!({
            "type": "host_tool_call",
            "id": id,
            "toolCallId": format!("tc-{id}"),
            "toolName": "read_guidance",
            "arguments": {},
        })
    }

    fn result_text(result: &Value) -> &str {
        result["content"][0]["text"].as_str().expect("result text")
    }

    #[test]
    fn parse_requires_correlation_id_tool_name_and_arguments() {
        let valid = parse_host_tool_call_frame(&json!({
            "type": "host_tool_call",
            "id": "call-1",
            "toolCallId": "tc-1",
            "toolName": "read_guidance",
            "arguments": null,
        }));
        assert!(valid.usable_id.as_deref() == Some("call-1"));
        let call = valid.result.expect("valid call");
        assert_eq!(call.id, "call-1");
        assert_eq!(call.tool_call_id.as_deref(), Some("tc-1"));
        assert_eq!(call.tool_name, "read_guidance");
        assert_eq!(call.arguments, Value::Null);

        for frame in [
            json!({"type": "host_tool_call", "id": "call-1", "arguments": {}}),
            json!({"type": "host_tool_call", "id": "call-1", "toolName": "", "arguments": {}}),
            json!({"type": "host_tool_call", "id": "call-1", "toolName": "t"}),
            json!({"type": "host_tool_call", "id": "call-1", "toolName": "t", "arguments": null, "extra": true}),
            json!({"type": "host_tool_call", "id": "call-1", "toolName": "t", "arguments": null, "futureField": {"ignored": true}}),
            json!({"type": "other", "id": "call-1", "toolName": "t", "arguments": null}),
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
                reason: HostToolCancelReason::TurnAbort,
            },
            HostToolFailure::InvalidCall,
            HostToolFailure::DuplicatePendingCall,
            HostToolFailure::HandlerScopeMismatch,
            HostToolFailure::Refused {
                code: HostToolRefusalCode::UnauthorizedTool,
            },
            HostToolFailure::HandlerPanicked,
            HostToolFailure::WorkerSpawnFailed {
                call_id: "call-1".to_string(),
            },
            HostToolFailure::DeliveryFailed {
                call_id: "call-1".to_string(),
                failure: RpcFailure::Disposed,
            },
        ];
        for failure in failures {
            let rendered = format!("{failure} {failure:?}");
            assert!(!rendered.contains("secret"));
            assert!(!rendered.contains("argument"));
        }
    }

    #[test]
    fn adapter_error_codes_have_stable_wire_strings() {
        let cases = [
            (
                HostToolErrorCode::DuplicatePendingCall,
                "duplicate_pending_call",
            ),
            (
                HostToolErrorCode::HandlerScopeMismatch,
                "handler_scope_mismatch",
            ),
            (HostToolErrorCode::InvalidCall, "invalid_call"),
            (HostToolErrorCode::TooManyPending, "too_many_pending"),
            (HostToolErrorCode::Timeout, "host_tool_timeout"),
            (HostToolErrorCode::Cancelled, "cancelled"),
            (HostToolErrorCode::HandlerPanicked, "handler_panicked"),
            (HostToolErrorCode::WorkerSpawnFailed, "worker_spawn_failed"),
            (HostToolErrorCode::DeliveryFailed, "delivery_failed"),
        ];
        for (code, wire) in cases {
            assert_eq!(code.as_str(), wire);
            assert_eq!(code.to_string(), wire);
        }
    }

    #[test]
    fn result_frames_use_single_text_block_and_plain_error_text() {
        let redactor = Redactor::default();
        let success = build_result_frame(
            "call-1",
            Some("tc-1"),
            ResultBody::Success(&json!({"ok": true})),
            &redactor,
        );
        assert_eq!(success["type"], "host_tool_result");
        assert_eq!(success["id"], "call-1");
        assert_eq!(success["toolCallId"], "tc-1");
        assert!(success.get("isError").is_none());
        assert_eq!(success["content"].as_array().expect("content").len(), 1);
        assert_eq!(success["content"][0]["type"], "text");
        assert_eq!(result_text(&success), "{\"ok\":true}");

        let refusal = HostToolRefusal::new(HostToolRefusalCode::UnauthorizedTool, "denied");
        let refused = build_result_frame("call-2", None, ResultBody::Refusal(&refusal), &redactor);
        assert_eq!(refused["isError"], true);
        assert!(refused.get("toolCallId").is_none());
        assert_eq!(refused["content"].as_array().expect("content").len(), 1);
        assert_eq!(result_text(&refused), "unauthorized_tool: denied");

        let timeout = HostToolFailure::Timeout;
        let failed = build_result_frame(
            "call-3",
            Some("tc-3"),
            ResultBody::Failure(&timeout),
            &redactor,
        );
        assert_eq!(failed["isError"], true);
        assert_eq!(
            result_text(&failed),
            "host_tool_timeout: host tool call timed out"
        );

        let panic = HostToolFailure::HandlerPanicked;
        let failed = build_result_frame("call-4", None, ResultBody::Failure(&panic), &redactor);
        assert_eq!(
            result_text(&failed),
            "handler_panicked: host tool handler panicked"
        );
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

    #[test]
    fn handler_panic_is_classified_and_plain_text() {
        let handler: Arc<dyn HostToolHandler> = Arc::new(PanickingHandler {
            scope: HostToolScope::Mind,
        });
        let bridge = Arc::new(HostToolBridge::new(
            handler,
            Redactor::default(),
            SessionKind::Mind,
            &limits_with_max(1),
        ));
        let sink = RecordingSink::new();
        bridge.submit_frame(&call_frame("call-panic"), &sink);
        bridge.wait_for_active_workers(0);
        assert_eq!(
            bridge.take_failures(),
            vec![HostToolFailure::HandlerPanicked]
        );
        let frames = sink.frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["isError"], true);
        assert_eq!(
            result_text(&frames[0]),
            "handler_panicked: host tool handler panicked"
        );
    }

    #[test]
    fn delivery_failure_is_recorded_with_typed_call_id_and_rpc_failure() {
        let handler: Arc<dyn HostToolHandler> = Arc::new(CountingHandler {
            scope: HostToolScope::Mind,
            calls: AtomicUsize::new(0),
        });
        let bridge = Arc::new(HostToolBridge::new(
            handler,
            Redactor::default(),
            SessionKind::Mind,
            &limits_with_max(1),
        ));
        let sink = RecordingSink::failing(RpcFailure::Disposed);
        bridge.submit_frame(&call_frame("call-delivery"), &sink);
        bridge.wait_for_active_workers(0);
        assert_eq!(
            bridge.take_failures(),
            vec![HostToolFailure::DeliveryFailed {
                call_id: "call-delivery".to_string(),
                failure: RpcFailure::Disposed,
            }]
        );
    }

    fn assert_slot_held_until_worker_finishes(expire: bool) {
        let gate = Arc::new(Gate::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = mpsc::channel();
        let handler: Arc<dyn HostToolHandler> = Arc::new(BlockingHandler {
            scope: HostToolScope::Mind,
            gate: Arc::clone(&gate),
            calls: Arc::clone(&calls),
            started: started_tx,
        });
        let bridge = Arc::new(HostToolBridge::new(
            handler,
            Redactor::default(),
            SessionKind::Mind,
            &limits_with_max(1),
        ));
        let sink = RecordingSink::new();

        bridge.submit_frame(&call_frame("call-1"), &sink);
        assert_eq!(
            started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("handler started"),
            "call-1"
        );
        assert_eq!(bridge.pending_count(), 1);
        assert_eq!(bridge.active_worker_count(), 1);

        if expire {
            let now = Instant::now() + Duration::from_secs(31);
            assert_eq!(bridge.expire_due(now, &sink), 1);
        } else {
            bridge.handle_cancel_frame(&json!({
                "type": "host_tool_cancel",
                "id": "call-1",
                "toolCallId": "tc-call-1",
            }));
        }
        assert_eq!(bridge.pending_count(), 0);
        assert_eq!(bridge.active_worker_count(), 1);
        let result_frames_after_signal = sink.frames().len();
        assert_eq!(result_frames_after_signal, usize::from(expire));

        bridge.submit_frame(&call_frame("call-2"), &sink);
        assert_eq!(bridge.pending_count(), 0);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let frames = sink.frames();
        let refused = frames
            .iter()
            .find(|frame| frame["id"] == "call-2")
            .expect("too_many_pending result");
        assert_eq!(refused["isError"], true);
        assert_eq!(
            result_text(refused),
            "too_many_pending: too many pending host tool calls"
        );

        let failures = bridge.take_failures();
        let expected_signal = if expire {
            HostToolFailure::Timeout
        } else {
            HostToolFailure::Cancelled {
                reason: HostToolCancelReason::HostToolCancel,
            }
        };
        assert!(failures.contains(&expected_signal));
        assert!(failures.contains(&HostToolFailure::TooManyPending));

        gate.release();
        bridge.wait_for_active_workers(0);
        assert_eq!(bridge.pending_count(), 0);
        assert_eq!(
            sink.frames().len(),
            result_frames_after_signal + 1,
            "late completion must not send a result"
        );

        bridge.submit_frame(&call_frame("call-3"), &sink);
        bridge.wait_for_active_workers(0);
        let frames = sink.frames();
        let accepted = frames
            .iter()
            .find(|frame| frame["id"] == "call-3")
            .expect("accepted result after slot release");
        assert!(accepted.get("isError").is_none());
        assert_eq!(result_text(accepted), "{\"id\":\"call-3\"}");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn timed_out_still_running_worker_keeps_a_slot_until_it_finishes() {
        assert_slot_held_until_worker_finishes(true);
    }

    #[test]
    fn cancelled_still_running_worker_keeps_a_slot_until_it_finishes() {
        assert_slot_held_until_worker_finishes(false);
    }

    fn assert_late_completion_after_id_reuse(expire: bool) {
        let old_gate = Arc::new(Gate::new());
        let new_gate = Arc::new(Gate::new());
        let (started_tx, started_rx) = mpsc::channel();
        let handler: Arc<dyn HostToolHandler> = Arc::new(SequencedBlockingHandler {
            scope: HostToolScope::Mind,
            gates: vec![Arc::clone(&old_gate), Arc::clone(&new_gate)],
            next_index: AtomicUsize::new(0),
            started: started_tx,
        });
        let bridge = Arc::new(HostToolBridge::new(
            handler,
            Redactor::default(),
            SessionKind::Mind,
            &limits_with_max(2),
        ));
        let sink = RecordingSink::new();

        let old_frame = json!({
            "type": "host_tool_call",
            "id": "call-1",
            "toolCallId": "tc-old",
            "toolName": "read_guidance",
            "arguments": {},
        });
        bridge.submit_frame(&old_frame, &sink);
        assert_eq!(
            started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("old handler started"),
            ("call-1".to_string(), 0)
        );
        assert_eq!(bridge.pending_count(), 1);
        assert_eq!(bridge.active_worker_count(), 1);

        if expire {
            let now = Instant::now() + Duration::from_secs(31);
            assert_eq!(bridge.expire_due(now, &sink), 1);
        } else {
            bridge.handle_cancel_frame(&json!({
                "type": "host_tool_cancel",
                "id": "call-1",
                "toolCallId": "tc-old",
            }));
        }
        assert_eq!(bridge.pending_count(), 0);
        assert_eq!(bridge.active_worker_count(), 1);
        let frames_after_signal = sink.frames().len();
        assert_eq!(frames_after_signal, usize::from(expire));

        let new_frame = json!({
            "type": "host_tool_call",
            "id": "call-1",
            "toolCallId": "tc-new",
            "toolName": "read_guidance",
            "arguments": {},
        });
        bridge.submit_frame(&new_frame, &sink);
        assert_eq!(
            started_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("new handler started"),
            ("call-1".to_string(), 1)
        );
        assert_eq!(bridge.pending_count(), 1);
        assert_eq!(bridge.active_worker_count(), 2);
        let frames_after_new_reservation = sink.frames().len();
        assert_eq!(frames_after_new_reservation, frames_after_signal);

        old_gate.release();
        bridge.wait_for_active_workers(1);
        assert_eq!(
            bridge.pending_count(),
            1,
            "late completion must not remove the new pending entry"
        );
        assert_eq!(
            sink.frames().len(),
            frames_after_new_reservation,
            "late completion must not send a frame"
        );

        new_gate.release();
        bridge.wait_for_active_workers(0);
        assert_eq!(bridge.pending_count(), 0);

        let frames = sink.frames();
        assert_eq!(frames.len(), frames_after_new_reservation + 1);
        let delivered = frames.last().expect("new result frame");
        assert_eq!(delivered["id"], "call-1");
        assert_eq!(delivered["toolCallId"], "tc-new");
        assert!(delivered.get("isError").is_none());
        assert_eq!(result_text(delivered), "{\"attempt\":1,\"id\":\"call-1\"}");

        let failures = bridge.take_failures();
        let expected_signal = if expire {
            HostToolFailure::Timeout
        } else {
            HostToolFailure::Cancelled {
                reason: HostToolCancelReason::HostToolCancel,
            }
        };
        assert_eq!(failures, vec![expected_signal]);
    }

    #[test]
    fn timed_out_worker_late_completion_is_ignored_after_id_reuse() {
        assert_late_completion_after_id_reuse(true);
    }

    #[test]
    fn cancelled_worker_late_completion_is_ignored_after_id_reuse() {
        assert_late_completion_after_id_reuse(false);
    }
}
