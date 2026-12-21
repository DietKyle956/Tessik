//! Adapter RPC v2 connection layer over real child process pipes.
//!
//! The connection owns the piped stdin/stdout/stderr transport, bounded
//! outbound command queue, bounded inbound event queue, pending request
//! correlation, and immediate child kill/reap when the connection fails. Child
//! stderr is drained in bounded chunks into a fixed buffer and discarded; no
//! raw stderr is logged. Process-tree teardown (Unix process group, Windows
//! Job Object) and graceful dispose timing belong to TES-64 and enter through
//! [`RpcChildHandle`]; this layer does not implement them. Framing, limits,
//! and error vocabulary come from the sibling RPC primitives.

use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::rpc::error::{CommandKind, FramingFailure, QueueDirection, RpcFailure};
use crate::rpc::frame::{FrameDecoder, encode_command_line};
use crate::rpc::limits::RpcLimits;
use crate::rpc::protocol::{
    ABORT_FRAME_TYPE, GET_STATE_FRAME_TYPE, NEGOTIATE_PROTOCOL_FRAME_TYPE,
    NEGOTIATED_PROTOCOL_VERSION, SET_HOST_TOOLS_FRAME_TYPE, is_control_result_frame_type,
    is_known_inbound_event_frame,
};
use crate::rpc::queue::BoundedEventQueue;

/// Handle to the child process owned by an [`RpcConnection`].
///
/// This trait is the seam for process lifecycle work. TES-64 replaces the
/// immediate child kill/reap used on connection failure with process-tree
/// (Unix process group, Windows Job Object) and graceful teardown behavior.
pub trait RpcChildHandle: Send {
    fn kill(&mut self) -> io::Result<()>;
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>>;
    fn wait(&mut self) -> io::Result<ExitStatus>;
}

impl RpcChildHandle for Child {
    fn kill(&mut self) -> io::Result<()> {
        Child::kill(self)
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        Child::try_wait(self)
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        Child::wait(self)
    }
}

struct ChildState {
    child: Option<Box<dyn RpcChildHandle>>,
    exit_status: Option<ExitStatus>,
    reaped: bool,
    reaping: bool,
}

struct ChildShared {
    state: Mutex<ChildState>,
    condvar: Condvar,
}

impl ChildShared {
    fn new(child: Box<dyn RpcChildHandle>) -> Self {
        Self {
            state: Mutex::new(ChildState {
                child: Some(child),
                exit_status: None,
                reaped: false,
                reaping: false,
            }),
            condvar: Condvar::new(),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, ChildState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn kill_and_reap(&self) -> Option<ExitStatus> {
        let mut state = self.lock_state();
        loop {
            if state.reaped {
                return state.exit_status;
            }
            if state.reaping {
                state = self
                    .condvar
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            let Some(mut child) = state.child.take() else {
                state = self
                    .condvar
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            };
            state.reaping = true;
            drop(state);

            let _ = child.kill();
            let status = child.wait().ok();
            drop(child);

            let mut state = self.lock_state();
            state.exit_status = status;
            state.reaped = true;
            state.reaping = false;
            drop(state);
            self.condvar.notify_all();
            return status;
        }
    }

    fn reap_on_eof(&self) -> Option<ExitStatus> {
        let mut state = self.lock_state();
        loop {
            if state.reaped {
                return state.exit_status;
            }
            if state.reaping {
                state = self
                    .condvar
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            let polled = state.child.as_mut().map(|child| child.try_wait());
            match polled {
                Some(Ok(Some(status))) => {
                    state.exit_status = Some(status);
                    state.reaped = true;
                    state.child = None;
                    drop(state);
                    self.condvar.notify_all();
                    return Some(status);
                }
                Some(Ok(None)) => {
                    drop(state);
                    thread::sleep(Duration::from_millis(1));
                    state = self.lock_state();
                }
                Some(Err(_)) => {
                    state.exit_status = None;
                    state.reaped = true;
                    state.child = None;
                    drop(state);
                    self.condvar.notify_all();
                    return None;
                }
                None => {
                    state = self
                        .condvar
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            }
        }
    }

    fn wait_for_exit(&self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = self.lock_state();
        loop {
            if state.reaped {
                return state.exit_status;
            }
            match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return state.exit_status;
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    let (guard, _) = self
                        .condvar
                        .wait_timeout(state, remaining)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    state = guard;
                }
                None => {
                    state = self
                        .condvar
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            }
        }
    }
}

struct ConnectionState {
    terminal: Option<RpcFailure>,
    disposed: bool,
    outbound: Option<SyncSender<Vec<u8>>>,
    pending: HashMap<u64, mpsc::Sender<Result<Value, RpcFailure>>>,
}

struct Threads {
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    stderr: Option<JoinHandle<()>>,
    reader_id: Option<ThreadId>,
    writer_id: Option<ThreadId>,
    stderr_id: Option<ThreadId>,
}

struct Shared {
    limits: RpcLimits,
    next_id: AtomicU64,
    state: Mutex<ConnectionState>,
    queue: BoundedEventQueue,
    child: ChildShared,
    threads: Mutex<Threads>,
}

impl Shared {
    fn lock_state(&self) -> MutexGuard<'_, ConnectionState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_threads(&self) -> MutexGuard<'_, Threads> {
        self.threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn join_threads_except_current(&self) {
        let current = thread::current().id();
        let mut handles = Vec::new();
        {
            let mut threads = self.lock_threads();
            if threads.reader_id != Some(current)
                && let Some(handle) = threads.reader.take()
            {
                handles.push(handle);
            }
            if threads.writer_id != Some(current)
                && let Some(handle) = threads.writer.take()
            {
                handles.push(handle);
            }
            if threads.stderr_id != Some(current)
                && let Some(handle) = threads.stderr.take()
            {
                handles.push(handle);
            }
        }
        for handle in handles {
            let _ = handle.join();
        }
    }
}

/// Live RPC v2 connection to one adapter child process.
///
/// Disposal here is immediate child kill/reap for connection failure. Graceful
/// process-tree teardown is owned by TES-64 through [`RpcChildHandle`].
pub struct RpcConnection {
    shared: Arc<Shared>,
}

impl RpcConnection {
    /// Spawns `command` with piped stdin, stdout, and stderr and starts the RPC
    /// transport threads.
    ///
    /// Child stderr is drained in bounded chunks into a fixed buffer and
    /// discarded so an unread stderr pipe never blocks the child. No raw
    /// stderr is logged; TES-71 replaces this sink with redacted bounded-line
    /// logging.
    pub fn spawn(mut command: Command, limits: RpcLimits) -> Result<Self, RpcFailure> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| RpcFailure::Io { kind: error.kind() })?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RpcFailure::Io {
                kind: ErrorKind::Other,
            });
        };
        let Some(stdout) = child.stdout.take() else {
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
            return Err(RpcFailure::Io {
                kind: ErrorKind::Other,
            });
        };
        let Some(stderr) = child.stderr.take() else {
            drop(stdin);
            drop(stdout);
            let _ = child.kill();
            let _ = child.wait();
            return Err(RpcFailure::Io {
                kind: ErrorKind::Other,
            });
        };
        Self::from_parts_with_stderr(stdin, stdout, Some(Box::new(stderr)), child, limits)
    }

    /// Builds a connection from already-owned transport halves and a child
    /// handle.
    pub fn from_parts(
        stdin: impl Write + Send + 'static,
        stdout: impl Read + Send + 'static,
        child: impl RpcChildHandle + 'static,
        limits: RpcLimits,
    ) -> Result<Self, RpcFailure> {
        Self::from_parts_with_stderr(stdin, stdout, None, child, limits)
    }

    fn from_parts_with_stderr(
        stdin: impl Write + Send + 'static,
        stdout: impl Read + Send + 'static,
        stderr: Option<Box<dyn Read + Send>>,
        child: impl RpcChildHandle + 'static,
        limits: RpcLimits,
    ) -> Result<Self, RpcFailure> {
        let (sender, receiver) = mpsc::sync_channel::<Vec<u8>>(limits.outbound_queue_capacity);
        let shared = Arc::new(Shared {
            limits: limits.clone(),
            next_id: AtomicU64::new(1),
            state: Mutex::new(ConnectionState {
                terminal: None,
                disposed: false,
                outbound: Some(sender),
                pending: HashMap::new(),
            }),
            queue: BoundedEventQueue::new(&limits),
            child: ChildShared::new(Box::new(child)),
            threads: Mutex::new(Threads {
                reader: None,
                writer: None,
                stderr: None,
                reader_id: None,
                writer_id: None,
                stderr_id: None,
            }),
        });

        let stderr_handle = match stderr {
            Some(stderr) => match thread::Builder::new()
                .name("rpc-stderr".to_string())
                .spawn(move || stderr_loop(stderr))
            {
                Ok(handle) => Some(handle),
                Err(error) => {
                    shared.child.kill_and_reap();
                    return Err(RpcFailure::Io { kind: error.kind() });
                }
            },
            None => None,
        };

        let writer_shared = Arc::clone(&shared);
        let writer_handle = match thread::Builder::new()
            .name("rpc-writer".to_string())
            .spawn(move || writer_loop(writer_shared, Box::new(stdin), receiver))
        {
            Ok(handle) => handle,
            Err(error) => {
                let failure = RpcFailure::Io { kind: error.kind() };
                {
                    let mut state = shared.lock_state();
                    state.disposed = true;
                    state.terminal = Some(failure.clone());
                    state.outbound = None;
                }
                shared.child.kill_and_reap();
                shared.queue.close_with_failure(failure.clone());
                if let Some(handle) = stderr_handle {
                    let _ = handle.join();
                }
                return Err(failure);
            }
        };

        let reader_shared = Arc::clone(&shared);
        let reader_handle = match thread::Builder::new()
            .name("rpc-reader".to_string())
            .spawn(move || reader_loop(reader_shared, Box::new(stdout), limits))
        {
            Ok(handle) => handle,
            Err(error) => {
                let failure = RpcFailure::Io { kind: error.kind() };
                {
                    let mut state = shared.lock_state();
                    state.disposed = true;
                    state.terminal = Some(failure.clone());
                    state.outbound = None;
                }
                shared.child.kill_and_reap();
                shared.queue.close_with_failure(failure.clone());
                let _ = writer_handle.join();
                if let Some(handle) = stderr_handle {
                    let _ = handle.join();
                }
                return Err(failure);
            }
        };

        {
            let mut threads = shared.lock_threads();
            threads.stderr_id = stderr_handle.as_ref().map(|handle| handle.thread().id());
            threads.writer_id = Some(writer_handle.thread().id());
            threads.reader_id = Some(reader_handle.thread().id());
            threads.stderr = stderr_handle;
            threads.writer = Some(writer_handle);
            threads.reader = Some(reader_handle);
        }

        Ok(Self { shared })
    }

    /// Sends the mandatory protocol negotiation control command.
    pub fn negotiate_protocol(&self) -> Result<Value, RpcFailure> {
        let params = Value::Object(Map::from_iter([(
            "protocolVersion".to_string(),
            Value::from(NEGOTIATED_PROTOCOL_VERSION),
        )]));
        self.request(
            NEGOTIATE_PROTOCOL_FRAME_TYPE,
            params,
            self.shared.limits.control_command_timeout,
        )
    }

    /// Sends the `get_state` control command.
    pub fn get_state(&self) -> Result<Value, RpcFailure> {
        self.request(
            GET_STATE_FRAME_TYPE,
            Value::Null,
            self.shared.limits.control_command_timeout,
        )
    }

    /// Sends the `set_host_tools` control command.
    pub fn set_host_tools(&self, tools: Vec<Value>) -> Result<Value, RpcFailure> {
        let params = Value::Object(Map::from_iter([("tools".to_string(), Value::Array(tools))]));
        self.request(
            SET_HOST_TOOLS_FRAME_TYPE,
            params,
            self.shared.limits.control_command_timeout,
        )
    }

    /// Sends the `abort` control command.
    pub fn abort(&self) -> Result<Value, RpcFailure> {
        self.request(
            ABORT_FRAME_TYPE,
            Value::Null,
            self.shared.limits.abort_command_timeout,
        )
    }

    /// Enqueues a fire-and-forget command and returns its correlation id.
    ///
    /// This method owns the correlation id: it injects a monotonic numeric
    /// `id` and overwrites any `id` field supplied in `params`. Callers that
    /// must preserve an explicit reply id, such as `host_tool_result`'s string
    /// call id, use [`Self::send_frame`] instead.
    pub fn send_command(&self, command_type: &str, params: Value) -> Result<u64, RpcFailure> {
        let mut fields = command_fields(params)?;
        let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
        fields.insert("type".to_string(), Value::String(command_type.to_string()));
        fields.insert("id".to_string(), Value::from(id));
        let line = encode_command_line(&self.shared.limits, &Value::Object(fields))
            .map_err(RpcFailure::Framing)?;
        self.enqueue_line(line)?;
        Ok(id)
    }

    /// Enqueues a pre-built frame with all fields preserved verbatim.
    ///
    /// The frame must be a JSON object with a string `type`, and it is subject
    /// to the host command byte cap. Host replies such as `host_tool_result`
    /// correlate by a string call id, so this never assigns or advances the
    /// monotonic command id counter.
    pub fn send_frame(&self, frame: Value) -> Result<(), RpcFailure> {
        let object = frame
            .as_object()
            .ok_or(RpcFailure::Framing(FramingFailure::MalformedFrame))?;
        if !object.get("type").is_some_and(Value::is_string) {
            return Err(RpcFailure::Framing(FramingFailure::MalformedFrame));
        }
        let line = encode_command_line(&self.shared.limits, &frame).map_err(RpcFailure::Framing)?;
        self.enqueue_line(line)
    }

    fn enqueue_line(&self, line: Vec<u8>) -> Result<(), RpcFailure> {
        let state = self.shared.lock_state();
        if let Some(failure) = &state.terminal {
            return Err(failure.clone());
        }
        if state.disposed {
            return Err(RpcFailure::Disposed);
        }
        let sender = state.outbound.clone().ok_or(RpcFailure::Disposed)?;
        match sender.try_send(line) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(RpcFailure::QueueOverflow {
                direction: QueueDirection::Outbound,
            }),
            Err(TrySendError::Disconnected(_)) => {
                Err(state.terminal.clone().unwrap_or(RpcFailure::Disposed))
            }
        }
    }

    /// Sends a command with a pending response correlation and waits up to
    /// `timeout` for the matching response frame.
    pub fn request(
        &self,
        command_type: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcFailure> {
        let mut fields = command_fields(params)?;
        let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
        fields.insert("type".to_string(), Value::String(command_type.to_string()));
        fields.insert("id".to_string(), Value::from(id));
        let line = encode_command_line(&self.shared.limits, &Value::Object(fields))
            .map_err(RpcFailure::Framing)?;

        let (sender_tx, receiver) = mpsc::channel::<Result<Value, RpcFailure>>();
        {
            let mut state = self.shared.lock_state();
            if let Some(failure) = &state.terminal {
                return Err(failure.clone());
            }
            if state.disposed {
                return Err(RpcFailure::Disposed);
            }
            let sender = state.outbound.clone().ok_or(RpcFailure::Disposed)?;
            state.pending.insert(id, sender_tx);
            match sender.try_send(line) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    state.pending.remove(&id);
                    return Err(RpcFailure::QueueOverflow {
                        direction: QueueDirection::Outbound,
                    });
                }
                Err(TrySendError::Disconnected(_)) => {
                    state.pending.remove(&id);
                    return Err(state.terminal.clone().unwrap_or(RpcFailure::Disposed));
                }
            }
        }

        match receiver.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => {
                self.shared.lock_state().pending.remove(&id);
                Err(RpcFailure::CommandTimeout {
                    command: CommandKind::from_command_type(command_type),
                    timeout,
                })
            }
            Err(RecvTimeoutError::Disconnected) => {
                let state = self.shared.lock_state();
                Err(state.terminal.clone().unwrap_or(RpcFailure::Disposed))
            }
        }
    }

    /// Waits for the next complete inbound frame, draining queued frames
    /// before reporting a terminal failure.
    pub fn recv_frame(&self) -> Result<Value, RpcFailure> {
        self.shared.queue.recv()
    }

    /// Waits up to `timeout` for the next complete inbound frame or terminal
    /// failure.
    pub fn recv_frame_timeout(&self, timeout: Duration) -> Result<Option<Value>, RpcFailure> {
        self.shared.queue.recv_timeout(timeout)
    }

    /// Terminates the connection idempotently, immediately kills and reaps the
    /// child for connection failure, closes the inbound queue, wakes all
    /// waiters, and joins the transport threads.
    ///
    /// This is immediate child disposal, not TES-64's process-tree graceful
    /// teardown (abort, stdin close, bounded wait), which extends
    /// [`RpcChildHandle`].
    pub fn dispose(&self) {
        let (failure, waiters) = {
            let mut state = self.shared.lock_state();
            state.disposed = true;
            let failure = match &state.terminal {
                Some(failure) => failure.clone(),
                None => {
                    let failure = RpcFailure::Disposed;
                    state.terminal = Some(failure.clone());
                    failure
                }
            };
            state.outbound = None;
            let waiters = state
                .pending
                .drain()
                .map(|(_, sender)| sender)
                .collect::<Vec<_>>();
            (failure, waiters)
        };
        self.shared.child.kill_and_reap();
        self.shared.queue.close_with_failure(failure.clone());
        for sender in waiters {
            let _ = sender.send(Err(failure.clone()));
        }
        self.shared.join_threads_except_current();
    }

    /// Returns whether the connection is disposed or terminal.
    pub fn is_disposed(&self) -> bool {
        self.shared.lock_state().disposed
    }

    /// Waits up to `timeout` for the child to be reaped.
    pub fn wait_for_exit(&self, timeout: Duration) -> Option<ExitStatus> {
        self.shared.child.wait_for_exit(timeout)
    }

    /// Returns whether the reader is paused at the inbound high-water mark.
    pub fn is_inbound_paused(&self) -> bool {
        self.shared.queue.is_paused()
    }
}

impl Drop for RpcConnection {
    fn drop(&mut self) {
        self.dispose();
    }
}

fn command_fields(params: Value) -> Result<Map<String, Value>, RpcFailure> {
    match params {
        Value::Null => Ok(Map::new()),
        Value::Object(fields) => Ok(fields),
        _ => Err(RpcFailure::Framing(FramingFailure::MalformedFrame)),
    }
}

fn finish_terminal(shared: &Shared, failure: RpcFailure, kill_child: bool) -> bool {
    let waiters = {
        let mut state = shared.lock_state();
        if state.terminal.is_some() || state.disposed {
            return false;
        }
        state.terminal = Some(failure.clone());
        state.disposed = true;
        state.outbound = None;
        state
            .pending
            .drain()
            .map(|(_, sender)| sender)
            .collect::<Vec<_>>()
    };
    if kill_child {
        shared.child.kill_and_reap();
    }
    shared.queue.close_with_failure(failure.clone());
    for sender in waiters {
        let _ = sender.send(Err(failure.clone()));
    }
    shared.join_threads_except_current();
    true
}

fn stderr_loop(mut stderr: Box<dyn Read + Send>) {
    // Drain in bounded chunks into a fixed buffer and discard. Raw stderr must
    // never be logged by this layer; TES-71 owns redacted bounded-line logging.
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match stderr.read(&mut buffer) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn writer_loop(shared: Arc<Shared>, mut stdin: Box<dyn Write + Send>, receiver: Receiver<Vec<u8>>) {
    while let Ok(line) = receiver.recv() {
        if let Err(error) = stdin.write_all(&line).and_then(|()| stdin.flush()) {
            finish_terminal(&shared, RpcFailure::Io { kind: error.kind() }, true);
            break;
        }
    }
}

fn reader_loop(shared: Arc<Shared>, mut stdout: Box<dyn Read + Send>, limits: RpcLimits) {
    let mut decoder = FrameDecoder::new(limits);
    let mut buffer = [0u8; 64 * 1024];
    loop {
        if !shared.queue.wait_until_below_high_water() {
            break;
        }
        if let Some(decoded) = decoder.next_frame() {
            match decoded {
                Ok(frame) => {
                    if !handle_frame(&shared, frame) {
                        break;
                    }
                }
                Err(failure) => {
                    finish_terminal(&shared, RpcFailure::Framing(failure), true);
                    break;
                }
            }
            continue;
        }
        match stdout.read(&mut buffer) {
            Ok(0) => {
                handle_eof(&shared, &mut decoder);
                break;
            }
            Ok(bytes) => decoder.feed(&buffer[..bytes]),
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => {
                finish_terminal(&shared, RpcFailure::Io { kind: error.kind() }, true);
                break;
            }
        }
    }
}

fn handle_eof(shared: &Shared, decoder: &mut FrameDecoder) {
    loop {
        match decoder.finish() {
            Some(Ok(frame)) => {
                if !handle_frame(shared, frame) {
                    return;
                }
            }
            Some(Err(failure)) => {
                finish_terminal(shared, RpcFailure::Framing(failure), true);
                return;
            }
            None => break,
        }
    }
    let status = shared.child.reap_on_eof();
    let code = status.and_then(|status| status.code());
    finish_terminal(shared, RpcFailure::ProcessExited { code }, false);
}

fn handle_frame(shared: &Shared, frame: Value) -> bool {
    let frame_type = frame.get("type").and_then(Value::as_str).unwrap_or("");
    if is_known_inbound_event_frame(frame_type) {
        if let Err(failure) = shared.queue.try_push(frame) {
            finish_terminal(shared, failure, true);
            return false;
        }
        return true;
    }

    // Only non-event frames with a numeric id correlate to pending control
    // requests. Known event frames may carry a numeric id of their own.
    if let Some(id) = frame.get("id").and_then(Value::as_u64) {
        let sender = shared.lock_state().pending.remove(&id);
        if let Some(sender) = sender {
            let _ = sender.send(Ok(frame));
            return true;
        }
    }

    if is_control_result_frame_type(frame_type) {
        return true;
    }
    tracing::warn!(
        frame_type = %frame_type,
        "skipping unknown additive RPC frame type"
    );
    true
}
