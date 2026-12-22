//! Adapter RPC v2 connection layer over real child process pipes.
//!
//! The connection owns the piped stdin/stdout/stderr transport, bounded
//! outbound command queue, bounded inbound event queue, pending request
//! correlation, process-tree teardown, and graceful disposal. Child stderr is
//! read in bounded 16 KiB lines, redacted, and logged through `tracing`;
//! overlong lines are dropped without logging any content so a truncated raw
//! prefix can never leak part of a secret. Framing, limits, and error
//! vocabulary come from the sibling RPC primitives.

use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use tessik_core::redaction::{Redactor, redact_and_cap};

use crate::rpc::error::{CommandKind, FramingFailure, QueueDirection, RpcFailure};
use crate::rpc::frame::{FrameDecoder, encode_command_line};
use crate::rpc::limits::{
    DISPOSE_GRACEFUL_WAIT, DISPOSE_KILL_WAIT, RpcLimits, STDERR_LINE_MAX_BYTES,
    WRITER_DRAIN_TIMEOUT,
};
use crate::rpc::process_tree::ProcessTreeChild;
use crate::rpc::protocol::{
    ABORT_FRAME_TYPE, COMPACT_FRAME_TYPE, FOLLOW_UP_FRAME_TYPE, GET_STATE_FRAME_TYPE,
    NEGOTIATE_PROTOCOL_FRAME_TYPE, NEGOTIATED_PROTOCOL_VERSION, PROMPT_FRAME_TYPE,
    SET_HOST_TOOLS_FRAME_TYPE, SET_MODEL_FRAME_TYPE, SET_THINKING_LEVEL_FRAME_TYPE,
    STEER_FRAME_TYPE, is_control_result_frame_type, is_known_inbound_event_frame,
};
use crate::rpc::queue::BoundedEventQueue;

/// Bounded waits used by [`RpcConnection::dispose_gracefully`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisposeTiming {
    /// How long to wait for the direct child to exit after an optional abort
    /// and stdin close, before killing the process tree.
    pub graceful_wait: Duration,
    /// How long to wait for the process tree to exit after the forced kill.
    pub kill_wait: Duration,
}

impl Default for DisposeTiming {
    fn default() -> Self {
        Self {
            graceful_wait: DISPOSE_GRACEFUL_WAIT,
            kill_wait: DISPOSE_KILL_WAIT,
        }
    }
}

/// Options for [`RpcConnection::dispose_gracefully`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisposeOptions {
    /// Send a best-effort `abort` command before closing stdin. Defaults to
    /// `true` so normal graceful dispose asks an active turn to stop.
    pub send_abort: bool,
    /// Bounded waits for graceful exit and forced process-tree kill.
    pub timing: DisposeTiming,
}

impl Default for DisposeOptions {
    fn default() -> Self {
        Self {
            send_abort: true,
            timing: DisposeTiming::default(),
        }
    }
}

/// Observable result of [`RpcConnection::dispose_gracefully`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisposeOutcome {
    /// The direct child exited within the graceful window before the process
    /// tree kill was needed for it.
    pub exited_before_kill: bool,
    /// The direct child was still running after the graceful window, so the
    /// process tree had to be force-killed. Descendants are tree-killed even
    /// when this is `false` because the direct child exited gracefully.
    pub forced_kill: bool,
    /// The direct child's exit was confirmed.
    pub exited: bool,
    /// Direct child exit could not be confirmed, or the process tree kill
    /// failed or did not exit within the bounded waits; a payload-free warning
    /// was logged.
    pub leftover_warning: bool,
    /// Direct child exit code, when the platform reported one.
    pub status_code: Option<i32>,
}

impl DisposeOutcome {
    /// Outcome when there was no live child to dispose.
    pub const fn nothing_to_dispose() -> Self {
        Self {
            exited_before_kill: false,
            forced_kill: false,
            exited: false,
            leftover_warning: false,
            status_code: None,
        }
    }
}

/// Handle to the child process owned by an [`RpcConnection`].
///
/// This trait is the seam for process lifecycle work so tests can substitute
/// fake children while [`ProcessTreeChild`] provides real tree teardown.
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

enum ExitObservation {
    Exited(ExitStatus),
    ReapedWithoutStatus,
    StillRunning,
}

enum TerminateOutcome {
    ExitedBeforeKill(ExitStatus),
    KilledAndExited(ExitStatus),
    Leftover,
}

struct ChildState {
    child: Option<Box<dyn RpcChildHandle>>,
    exit_status: Option<ExitStatus>,
    reaped: bool,
    reaping: bool,
    tree_killed: bool,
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
                tree_killed: false,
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
                // The direct child already exited, but the process tree still
                // needs terminating so surviving descendants do not outlive
                // disposal.
                if !state.tree_killed {
                    match state.child.as_mut() {
                        Some(child) => {
                            if child.kill().is_ok() {
                                state.tree_killed = true;
                            }
                        }
                        None => state.tree_killed = true,
                    }
                }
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
            state.tree_killed = true;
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
                    if !state.tree_killed {
                        match state.child.as_mut() {
                            Some(child) => {
                                if child.kill().is_ok() {
                                    state.tree_killed = true;
                                }
                            }
                            None => state.tree_killed = true,
                        }
                    }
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
                    if !state.tree_killed {
                        match state.child.as_mut() {
                            Some(child) => {
                                if child.kill().is_ok() {
                                    state.tree_killed = true;
                                }
                            }
                            None => state.tree_killed = true,
                        }
                    }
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

    fn current_exit(&self) -> ExitObservation {
        let state = self.lock_state();
        if state.reaped {
            return match state.exit_status {
                Some(status) => ExitObservation::Exited(status),
                None => ExitObservation::ReapedWithoutStatus,
            };
        }
        ExitObservation::StillRunning
    }

    fn poll_exit(&self) -> ExitObservation {
        let mut state = self.lock_state();
        if state.reaped {
            return match state.exit_status {
                Some(status) => ExitObservation::Exited(status),
                None => ExitObservation::ReapedWithoutStatus,
            };
        }
        if state.reaping {
            return ExitObservation::StillRunning;
        }
        match state.child.as_mut().map(|child| child.try_wait()) {
            Some(Ok(Some(status))) => {
                state.exit_status = Some(status);
                state.reaped = true;
                drop(state);
                self.condvar.notify_all();
                ExitObservation::Exited(status)
            }
            Some(Ok(None)) => ExitObservation::StillRunning,
            Some(Err(_)) => {
                state.exit_status = None;
                state.reaped = true;
                drop(state);
                self.condvar.notify_all();
                ExitObservation::ReapedWithoutStatus
            }
            None => ExitObservation::StillRunning,
        }
    }

    fn wait_for_direct_exit(&self, timeout: Duration) -> ExitObservation {
        let deadline = Instant::now().checked_add(timeout);
        loop {
            match self.poll_exit() {
                ExitObservation::Exited(status) => return ExitObservation::Exited(status),
                ExitObservation::ReapedWithoutStatus => {
                    return ExitObservation::ReapedWithoutStatus;
                }
                ExitObservation::StillRunning => {}
            }
            match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return self.current_exit();
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    thread::sleep(remaining.min(Duration::from_millis(5)));
                }
                None => thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    fn terminate_tree_and_wait(&self, timeout: Duration) -> TerminateOutcome {
        let deadline = Instant::now().checked_add(timeout);
        let child = {
            let mut state = self.lock_state();
            loop {
                if state.reaped {
                    if !state.tree_killed {
                        match state.child.as_mut() {
                            Some(child) => {
                                if child.kill().is_ok() {
                                    state.tree_killed = true;
                                }
                            }
                            None => state.tree_killed = true,
                        }
                    }
                    return match state.exit_status {
                        Some(status) => TerminateOutcome::ExitedBeforeKill(status),
                        None => TerminateOutcome::Leftover,
                    };
                }
                let taken = if state.reaping {
                    None
                } else {
                    state.child.take()
                };
                if let Some(mut child) = taken {
                    state.reaping = true;
                    if child.kill().is_ok() {
                        state.tree_killed = true;
                    }
                    break child;
                }
                match deadline {
                    Some(deadline) => {
                        let now = Instant::now();
                        if now >= deadline {
                            return TerminateOutcome::Leftover;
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
        };

        let mut child = child;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    drop(child);
                    let mut state = self.lock_state();
                    state.reaping = false;
                    state.reaped = true;
                    state.exit_status = Some(status);
                    drop(state);
                    self.condvar.notify_all();
                    return TerminateOutcome::KilledAndExited(status);
                }
                Ok(None) => {}
                Err(_) => {
                    drop(child);
                    let mut state = self.lock_state();
                    state.reaping = false;
                    state.reaped = true;
                    state.exit_status = None;
                    drop(state);
                    self.condvar.notify_all();
                    return TerminateOutcome::Leftover;
                }
            }
            match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        let mut state = self.lock_state();
                        state.reaping = false;
                        state.child = Some(child);
                        drop(state);
                        self.condvar.notify_all();
                        return TerminateOutcome::Leftover;
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    thread::sleep(remaining.min(Duration::from_millis(5)));
                }
                None => thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// Terminates the whole process tree even when the direct child has
    /// already exited, so surviving descendants do not outlive disposal.
    fn terminate_tree(&self) -> bool {
        let mut state = self.lock_state();
        if state.tree_killed {
            return true;
        }
        let result = match state.child.as_mut() {
            Some(child) => child.kill(),
            None => Ok(()),
        };
        if result.is_ok() {
            state.tree_killed = true;
        }
        result.is_ok()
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
    writer_finished: Mutex<bool>,
    writer_finished_condvar: Condvar,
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

    fn join_threads_except_current(&self, timeout: Duration) {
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
        let started = Instant::now();
        for handle in handles {
            loop {
                if handle.is_finished() {
                    let _ = handle.join();
                    break;
                }
                let elapsed = started.elapsed();
                if elapsed >= timeout {
                    // Detach instead of blocking forever on a thread whose
                    // pipe is still held open by a surviving descendant.
                    drop(handle);
                    break;
                }
                thread::sleep((timeout - elapsed).min(Duration::from_millis(1)));
            }
        }
    }

    /// Waits up to `timeout` for the reader thread to finish draining stdout
    /// to EOF before the inbound queue is closed. Frames emitted by the child
    /// before exit can still be in the pipe after the child is reaped; closing
    /// the queue first would reject them in `try_push` and lose them.
    ///
    /// Returns early when the reader is paused at the inbound high-water mark:
    /// the queue must be closed to wake it, so waiting longer cannot drain it.
    fn wait_for_reader_drain(&self, timeout: Duration) -> bool {
        let current = thread::current().id();
        let handle = {
            let mut threads = self.lock_threads();
            if threads.reader_id == Some(current) {
                return true;
            }
            let Some(handle) = threads.reader.take() else {
                return true;
            };
            handle
        };
        let started = Instant::now();
        loop {
            if handle.is_finished() {
                let _ = handle.join();
                return true;
            }
            if self.queue.is_paused() {
                self.restore_reader_handle(handle);
                return false;
            }
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                self.restore_reader_handle(handle);
                return false;
            }
            thread::sleep((timeout - elapsed).min(Duration::from_millis(1)));
        }
    }

    fn restore_reader_handle(&self, handle: JoinHandle<()>) {
        let mut threads = self.lock_threads();
        if threads.reader.is_none() {
            threads.reader = Some(handle);
        }
    }

    fn mark_writer_finished(&self) {
        let mut finished = self
            .writer_finished
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *finished = true;
        drop(finished);
        self.writer_finished_condvar.notify_all();
    }

    fn wait_for_writer_finished(&self, timeout: Duration) -> bool {
        let started = Instant::now();
        let mut finished = self
            .writer_finished
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if *finished {
                return true;
            }
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                return *finished;
            }
            let remaining = timeout - elapsed;
            let (guard, _) = self
                .writer_finished_condvar
                .wait_timeout(finished, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            finished = guard;
        }
    }

    /// Waits up to `timeout` for the writer thread to finish draining queued
    /// commands and close stdin. The caller joins or detaches the writer only
    /// after closing the inbound queue so a paused reader cannot block first.
    fn wait_for_writer_drain(&self, timeout: Duration) -> bool {
        let current = thread::current().id();
        if self.lock_threads().writer_id == Some(current) {
            return true;
        }
        self.wait_for_writer_finished(timeout)
    }

    fn detach_writer_except_current(&self) {
        let current = thread::current().id();
        let mut threads = self.lock_threads();
        if threads.writer_id != Some(current) {
            threads.writer.take();
        }
    }

    fn detach_threads_except_current(&self) {
        let current = thread::current().id();
        let mut threads = self.lock_threads();
        if threads.reader_id != Some(current) {
            threads.reader.take();
        }
        if threads.writer_id != Some(current) {
            threads.writer.take();
        }
        if threads.stderr_id != Some(current) {
            threads.stderr.take();
        }
    }
}

/// Cheap cloneable handle for sending pre-built frames over one connection.
///
/// The handle does not own disposal; the Session's [`RpcConnection`] remains
/// the sole owner so worker threads can send a host-tool result without
/// keeping the child lifecycle alive.
#[derive(Clone)]
pub(crate) struct RpcConnectionHandle {
    shared: Arc<Shared>,
}

impl RpcConnectionHandle {
    pub(crate) fn send_frame(&self, frame: Value) -> Result<(), RpcFailure> {
        send_frame_on(&self.shared, frame)
    }
}

/// Live RPC v2 connection to one adapter child process.
pub struct RpcConnection {
    shared: Arc<Shared>,
}

impl RpcConnection {
    /// Spawns `command` with piped stdin, stdout, and stderr and starts the RPC
    /// transport threads.
    ///
    /// Child stderr is read in bounded 16 KiB lines (overlong lines are
    /// dropped without logging their content), redacted with `redactor`, and
    /// logged through `tracing`, always draining the pipe to EOF so an unread
    /// pipe never blocks the child.
    pub fn spawn(
        mut command: Command,
        limits: RpcLimits,
        redactor: Redactor,
    ) -> Result<Self, RpcFailure> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = ProcessTreeChild::spawn(command)
            .map_err(|error| RpcFailure::Io { kind: error.kind() })?;
        let Some(stdin) = child.take_stdin() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RpcFailure::Io {
                kind: ErrorKind::Other,
            });
        };
        let Some(stdout) = child.take_stdout() else {
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
            return Err(RpcFailure::Io {
                kind: ErrorKind::Other,
            });
        };
        let Some(stderr) = child.take_stderr() else {
            drop(stdin);
            drop(stdout);
            let _ = child.kill();
            let _ = child.wait();
            return Err(RpcFailure::Io {
                kind: ErrorKind::Other,
            });
        };
        Self::from_parts_with_stderr(
            stdin,
            stdout,
            Some(Box::new(stderr)),
            child,
            limits,
            redactor,
        )
    }

    /// Builds a connection from already-owned transport halves and a child
    /// handle.
    pub fn from_parts(
        stdin: impl Write + Send + 'static,
        stdout: impl Read + Send + 'static,
        child: impl RpcChildHandle + 'static,
        limits: RpcLimits,
    ) -> Result<Self, RpcFailure> {
        Self::from_parts_with_stderr(stdin, stdout, None, child, limits, Redactor::default())
    }

    fn from_parts_with_stderr(
        stdin: impl Write + Send + 'static,
        stdout: impl Read + Send + 'static,
        stderr: Option<Box<dyn Read + Send>>,
        child: impl RpcChildHandle + 'static,
        limits: RpcLimits,
        redactor: Redactor,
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
            writer_finished: Mutex::new(false),
            writer_finished_condvar: Condvar::new(),
        });

        let stderr_handle = match stderr {
            Some(stderr) => match thread::Builder::new()
                .name("rpc-stderr".to_string())
                .spawn(move || stderr_loop(stderr, redactor))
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
        let writer_handle =
            match thread::Builder::new()
                .name("rpc-writer".to_string())
                .spawn(move || {
                    writer_loop(Arc::clone(&writer_shared), Box::new(stdin), receiver);
                    writer_shared.mark_writer_finished();
                }) {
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

    /// Returns a cheap cloneable frame-sending handle for worker threads.
    pub(crate) fn handle(&self) -> RpcConnectionHandle {
        RpcConnectionHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Sends the `abort` control command.
    pub fn abort(&self) -> Result<Value, RpcFailure> {
        self.request(
            ABORT_FRAME_TYPE,
            Value::Null,
            self.shared.limits.abort_command_timeout,
        )
    }

    /// Enqueues a fire-and-forget `prompt` command and returns its correlation
    /// id. Completion is observed through the inbound `prompt_result` event.
    pub fn send_prompt(&self, message: &str) -> Result<u64, RpcFailure> {
        let params = Value::Object(Map::from_iter([(
            "message".to_string(),
            Value::String(message.to_string()),
        )]));
        self.send_command(PROMPT_FRAME_TYPE, params)
    }

    /// Sends the `steer` control command.
    pub fn steer(&self, message: &str) -> Result<Value, RpcFailure> {
        let params = Value::Object(Map::from_iter([(
            "message".to_string(),
            Value::String(message.to_string()),
        )]));
        self.request(
            STEER_FRAME_TYPE,
            params,
            self.shared.limits.control_command_timeout,
        )
    }

    /// Sends the `follow_up` control command.
    pub fn follow_up(&self, message: &str) -> Result<Value, RpcFailure> {
        let params = Value::Object(Map::from_iter([(
            "message".to_string(),
            Value::String(message.to_string()),
        )]));
        self.request(
            FOLLOW_UP_FRAME_TYPE,
            params,
            self.shared.limits.control_command_timeout,
        )
    }

    /// Sends the `compact` control command with optional custom instructions.
    pub fn compact(&self, custom_instructions: Option<&str>) -> Result<Value, RpcFailure> {
        let mut fields = Map::new();
        if let Some(instructions) = custom_instructions {
            fields.insert(
                "customInstructions".to_string(),
                Value::String(instructions.to_string()),
            );
        }
        self.request(
            COMPACT_FRAME_TYPE,
            Value::Object(fields),
            self.shared.limits.control_command_timeout,
        )
    }

    /// Sends the `set_model` control command.
    pub fn set_model(&self, provider: &str, model_id: &str) -> Result<Value, RpcFailure> {
        let params = Value::Object(Map::from_iter([
            ("provider".to_string(), Value::String(provider.to_string())),
            ("modelId".to_string(), Value::String(model_id.to_string())),
        ]));
        self.request(
            SET_MODEL_FRAME_TYPE,
            params,
            self.shared.limits.control_command_timeout,
        )
    }

    /// Sends the `set_thinking_level` control command.
    pub fn set_thinking_level(&self, level: &str) -> Result<Value, RpcFailure> {
        let params = Value::Object(Map::from_iter([(
            "level".to_string(),
            Value::String(level.to_string()),
        )]));
        self.request(
            SET_THINKING_LEVEL_FRAME_TYPE,
            params,
            self.shared.limits.control_command_timeout,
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
        send_frame_on(&self.shared, frame)
    }

    fn enqueue_line(&self, line: Vec<u8>) -> Result<(), RpcFailure> {
        enqueue_line_on(&self.shared, line)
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
    /// child process tree for connection failure, closes the inbound queue,
    /// wakes all waiters, and joins the transport threads.
    ///
    /// This is immediate disposal with no graceful wait; [`Self::dispose_gracefully`]
    /// provides the bounded abort/stdin-close/wait/kill teardown.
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
        self.shared
            .join_threads_except_current(WRITER_DRAIN_TIMEOUT);
    }

    /// Gracefully disposes the connection using the ADR-0004 timing.
    ///
    /// When `options.send_abort` is set, enqueues a best-effort `abort` command
    /// without awaiting its response, ignoring enqueue refusal or an already
    /// disposed connection. It then stops outbound commands and closes child
    /// stdin so EOF is delivered after the writer flushes the queued abort. A
    /// bounded writer-drain phase waits up to
    /// `WRITER_DRAIN_TIMEOUT.min(timing.graceful_wait)` for the writer to
    /// flush queued commands and close stdin, detaching a wedged writer rather
    /// than blocking disposal.
    ///
    /// Next it waits up to `timing.graceful_wait` for the direct child to
    /// exit. The process tree is terminated even when the direct child exits
    /// gracefully, so surviving descendants are removed on that path too. If
    /// the direct child is still running after the graceful window, the whole
    /// process tree is force-killed and the direct child is given up to
    /// `timing.kill_wait` to exit. The reader is then given a bounded window
    /// to drain frames the child emitted before exiting (such as an abort
    /// acknowledgement or notice) to EOF before the inbound queue is closed,
    /// so receivers observe those frames before the disposal failure. Closing
    /// the queue also wakes a reader paused at the inbound high-water mark or
    /// waiting receivers, before the transport threads are joined with a
    /// bounded timeout (or detached when the tree is left over).
    ///
    /// Pending request waiters wake with [`RpcFailure::Disposed`]. If the
    /// connection was already disposed this returns without sending or killing
    /// again, reporting the observed exit state.
    pub fn dispose_gracefully(&self, options: DisposeOptions) -> DisposeOutcome {
        let already_disposed = self.shared.lock_state().disposed;
        if already_disposed {
            return self.already_disposed_outcome();
        }

        if options.send_abort {
            // Enqueue only: the abort response is not awaited so a child that
            // never acknowledges abort cannot stall teardown. The writer
            // drains queued commands before closing stdin.
            let _ = self.send_command(ABORT_FRAME_TYPE, Value::Null);
        }

        let failure = {
            let mut state = self.shared.lock_state();
            if state.disposed {
                drop(state);
                return self.already_disposed_outcome();
            }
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
            drop(state);
            for sender in waiters {
                let _ = sender.send(Err(failure.clone()));
            }
            failure
        };

        // Dropping the last outbound sender makes the writer drain queued
        // commands (including abort) and then drop child stdin, delivering EOF.
        // Wait only a bounded time so a child that stopped reading stdin cannot
        // wedge disposal before the graceful wait and forced tree kill. If the
        // writer stalls, detach only the writer; killing the tree later closes
        // the pipes and unblocks it, and the remaining threads are joined only
        // after the inbound queue is closed below.
        let writer_drain_timeout = WRITER_DRAIN_TIMEOUT.min(options.timing.graceful_wait);
        if !self.shared.wait_for_writer_drain(writer_drain_timeout) {
            self.shared.detach_writer_except_current();
        }

        let mut exited_before_kill = false;
        let mut forced_kill = false;
        let mut exited = false;
        let mut leftover_warning = false;
        let mut status_code = None;

        match self
            .shared
            .child
            .wait_for_direct_exit(options.timing.graceful_wait)
        {
            ExitObservation::Exited(status) => {
                exited_before_kill = true;
                exited = true;
                status_code = status.code();
                // The direct child exited gracefully, but descendants in the
                // process group or Job may still be alive. Terminate the tree
                // without reporting a forced kill of the direct child.
                if !self.shared.child.terminate_tree() {
                    leftover_warning = true;
                }
            }
            ExitObservation::ReapedWithoutStatus => {
                exited_before_kill = true;
                leftover_warning = true;
                let _ = self.shared.child.terminate_tree();
            }
            ExitObservation::StillRunning => {
                match self
                    .shared
                    .child
                    .terminate_tree_and_wait(options.timing.kill_wait)
                {
                    TerminateOutcome::ExitedBeforeKill(status) => {
                        exited_before_kill = true;
                        exited = true;
                        status_code = status.code();
                    }
                    TerminateOutcome::KilledAndExited(status) => {
                        forced_kill = true;
                        exited = true;
                        status_code = status.code();
                    }
                    TerminateOutcome::Leftover => {
                        forced_kill = true;
                        leftover_warning = true;
                    }
                }
            }
        }

        if leftover_warning {
            // Close the inbound queue to wake a paused reader, then detach
            // rather than waiting on a pipe a surviving descendant may hold.
            self.shared.queue.close_with_failure(failure);
            tracing::warn!("RPC child process tree did not exit cleanly during dispose");
            self.shared.detach_threads_except_current();
        } else {
            let thread_join_timeout = WRITER_DRAIN_TIMEOUT.min(options.timing.kill_wait);
            let drain_started = Instant::now();
            // Let the reader drain frames the child emitted before exiting
            // (for example an abort acknowledgement/notice) to EOF before the
            // inbound queue is closed with the disposal failure. Otherwise
            // those frames race `close_with_failure` and `try_push` rejects
            // them, so receivers see `Disposed` without the queued frames.
            let _ = self.shared.wait_for_reader_drain(thread_join_timeout);
            // Close the inbound queue before joining any remaining transport
            // thread so a reader paused at the inbound high-water mark is
            // woken and exits.
            self.shared.queue.close_with_failure(failure);
            let remaining = thread_join_timeout.saturating_sub(drain_started.elapsed());
            self.shared.join_threads_except_current(remaining);
        }

        DisposeOutcome {
            exited_before_kill,
            forced_kill,
            exited,
            leftover_warning,
            status_code,
        }
    }

    fn already_disposed_outcome(&self) -> DisposeOutcome {
        match self.shared.child.current_exit() {
            ExitObservation::Exited(status) => DisposeOutcome {
                exited_before_kill: false,
                forced_kill: false,
                exited: true,
                leftover_warning: false,
                status_code: status.code(),
            },
            ExitObservation::ReapedWithoutStatus => {
                tracing::warn!("RPC child process tree did not exit cleanly during dispose");
                DisposeOutcome {
                    exited_before_kill: false,
                    forced_kill: false,
                    exited: false,
                    leftover_warning: true,
                    status_code: None,
                }
            }
            ExitObservation::StillRunning => DisposeOutcome::nothing_to_dispose(),
        }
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

fn send_frame_on(shared: &Shared, frame: Value) -> Result<(), RpcFailure> {
    let object = frame
        .as_object()
        .ok_or(RpcFailure::Framing(FramingFailure::MalformedFrame))?;
    if !object.get("type").is_some_and(Value::is_string) {
        return Err(RpcFailure::Framing(FramingFailure::MalformedFrame));
    }
    let line = encode_command_line(&shared.limits, &frame).map_err(RpcFailure::Framing)?;
    enqueue_line_on(shared, line)
}

fn enqueue_line_on(shared: &Shared, line: Vec<u8>) -> Result<(), RpcFailure> {
    let state = shared.lock_state();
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

fn command_fields(params: Value) -> Result<Map<String, Value>, RpcFailure> {
    match params {
        Value::Null => Ok(Map::new()),
        Value::Object(fields) => Ok(fields),
        _ => Err(RpcFailure::Framing(FramingFailure::MalformedFrame)),
    }
}

/// Classify a transport I/O failure against the child's actual exit state.
///
/// A transport write or read error often races a real child exit (for example
/// `BrokenPipe` once the child closes stdin on exit). When the child has
/// exited, the failure must surface as [`RpcFailure::ProcessExited`] so the
/// Session emits its typed `process_exited` event instead of an untyped I/O
/// error.
fn terminal_failure_for_io(shared: &Shared, kind: ErrorKind) -> RpcFailure {
    match shared.child.poll_exit() {
        ExitObservation::Exited(status) => RpcFailure::ProcessExited {
            code: status.code(),
        },
        ExitObservation::ReapedWithoutStatus => RpcFailure::ProcessExited { code: None },
        ExitObservation::StillRunning => RpcFailure::Io { kind },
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
    shared.join_threads_except_current(WRITER_DRAIN_TIMEOUT);
    true
}

/// Fixed marker logged when a stderr line exceeds the bounded line size.
///
/// Overlong lines are never logged partially: truncating raw bytes before
/// redaction could expose a prefix of a loaded provider secret or credential
/// that straddles the cap.
const STDERR_OVERLONG_MARKER: &str = "[overlong stderr line dropped]";

fn stderr_loop(mut stderr: Box<dyn Read + Send>, redactor: Redactor) {
    let mut buffer = [0u8; 8 * 1024];
    let mut line = Vec::with_capacity(STDERR_LINE_MAX_BYTES.min(4096));
    let mut truncated = false;
    loop {
        match stderr.read(&mut buffer) {
            Ok(0) => {
                flush_stderr_line(&mut line, &mut truncated, &redactor);
                break;
            }
            Ok(bytes) => {
                let mut chunk = &buffer[..bytes];
                while !chunk.is_empty() {
                    match chunk.iter().position(|byte| *byte == b'\n') {
                        Some(index) => {
                            append_stderr_line_bytes(&mut line, &chunk[..index], &mut truncated);
                            flush_stderr_line(&mut line, &mut truncated, &redactor);
                            chunk = &chunk[index + 1..];
                        }
                        None => {
                            append_stderr_line_bytes(&mut line, chunk, &mut truncated);
                            break;
                        }
                    }
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn append_stderr_line_bytes(line: &mut Vec<u8>, bytes: &[u8], truncated: &mut bool) {
    if bytes.is_empty() {
        return;
    }
    let remaining = STDERR_LINE_MAX_BYTES.saturating_sub(line.len());
    if bytes.len() > remaining {
        line.extend_from_slice(&bytes[..remaining]);
        *truncated = true;
    } else {
        line.extend_from_slice(bytes);
    }
}

fn flush_stderr_line(line: &mut Vec<u8>, truncated: &mut bool, redactor: &Redactor) {
    let was_truncated = std::mem::take(truncated);
    if was_truncated {
        // Never log a partial overlong line: redaction only sees the retained
        // prefix, so a secret straddling the cap would leak an unredacted
        // prefix. Drop the content entirely after draining to the newline.
        line.clear();
        tracing::info!(line = %STDERR_OVERLONG_MARKER, "OMP child stderr");
        return;
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    if line.is_empty() {
        return;
    }
    let text = String::from_utf8_lossy(line);
    let redacted = redact_and_cap(&text, redactor, STDERR_LINE_MAX_BYTES);
    line.clear();
    if redacted.is_empty() {
        return;
    }
    tracing::info!(line = %redacted, "OMP child stderr");
}

fn writer_loop(shared: Arc<Shared>, mut stdin: Box<dyn Write + Send>, receiver: Receiver<Vec<u8>>) {
    while let Ok(line) = receiver.recv() {
        if let Err(error) = stdin.write_all(&line).and_then(|()| stdin.flush()) {
            let failure = terminal_failure_for_io(&shared, error.kind());
            finish_terminal(&shared, failure, true);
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
                let failure = terminal_failure_for_io(&shared, error.kind());
                finish_terminal(&shared, failure, true);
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
