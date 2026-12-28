//! Lazy OMP Session handle and mandatory RPC v2 open handshake (ADR 0004).
//!
//! Opening a [`Session`] prepares its isolated files and stores the complete
//! core-supplied host tool definitions without spawning a child. The first
//! prompt or dispatch reaches the lazy-spawn gate, which spawns one child
//! lazily and runs the mandatory ready, v2 negotiation, built-in tool
//! surface, host tool installation, exact `toolNames`, and canonical schema
//! hash verification. Any failure disposes the child before returning.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tessik_contract::{
    Provider, SessionEvent, SessionModelChanged, SessionProcessExited, SessionRenewedReason,
    SessionRenewedResumeFailure, SessionStatusState, SessionSteeringUpdated, ThinkingLevel,
};
use tessik_core::keychain::{Keychain, KeychainError};
use tessik_core::redaction::Redactor;
use tessik_core::{
    HostToolHandler, OpenSessionRecord, PreparedNewSession, RenewSessionRecord, RoleChangePlan,
    SessionLedger, SessionLedgerError, SessionRecord, SessionRowStatus, SessionTarget,
    new_session_id, plan_role_change, provider_key_account, validate_open_session_record,
};

use crate::host_tool::{HostToolBridge, HostToolCancelReason, HostToolFailure};
use crate::launch::{
    HostEnvironment, LaunchError, LaunchPlan, NativeFileRefError, NativeFileStatus,
    PreparedSession, ResumeStamp, SessionModel, SessionProfile, SessionRequest, StoredResumeState,
    append_transcript_events, classify_renewal, compute_resume_stamp, inspect_native_session_file,
    prepare_session_for_dir_key, resolve_native_session_file, stored_native_file_ref,
    validate_session_id,
};
use crate::normalize::{SessionNormalizer, ToolAuditEntry, UsageFact};
use crate::omp::VerifiedOmpBinary;
use crate::rpc::connection::{DisposeOptions, DisposeOutcome, RpcConnection};
use crate::rpc::error::{
    CapabilityMismatchDetail, CommandKind, HandshakeStage, InvalidSurfaceReason,
    InvalidToolDefinitionReason, ProtocolFailure, RpcFailure,
};
use crate::rpc::limits::RpcLimits;
use crate::rpc::protocol::{
    AGENT_END_FRAME_TYPE, GET_STATE_FRAME_TYPE, HOST_TOOL_CALL_FRAME_TYPE,
    HOST_TOOL_CANCEL_FRAME_TYPE, HOST_TOOL_UPDATE_FRAME_TYPE, NEGOTIATED_PROTOCOL_VERSION,
    PROMPT_RESULT_FRAME_TYPE, READY_FRAME_TYPE, READY_PROTOCOL_VERSION, SESSION_SETTLED_FIELD,
    SESSION_SETTLED_FRAME_TYPE, SET_HOST_TOOLS_FRAME_TYPE, TURN_END_FRAME_TYPE,
};
use crate::rpc::schema::canonical_schema_hash;

/// Observable lifecycle state of an open [`Session`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// Files are prepared and no child has been spawned.
    Prepared,
    /// The child is live and has passed the complete open handshake.
    Started,
}

/// Sink for normalized usage facts emitted by a Session stream.
///
/// The Session calls [`UsageRecorder::record_usage`] at most once per
/// `(session_id, message_id)` after a successful recording. A failed call
/// leaves the key unrecorded so a replayed frame can retry; the error
/// propagates through [`SessionEventError::UsageRecorder`].
pub trait UsageRecorder: Send {
    /// Record one normalized usage fact.
    fn record_usage(
        &mut self,
        usage: UsageFact,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>>;
}

/// Sanitized failure reading a timestamp from a [`SessionClock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionClockError {
    /// The clock reported a time before the Unix epoch.
    BeforeEpoch,
    /// The timestamp does not fit in signed 64-bit Unix milliseconds.
    OutOfRange,
    /// The clock source is unavailable.
    Unavailable,
}

impl fmt::Display for SessionClockError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BeforeEpoch => formatter.write_str("session clock is before the Unix epoch"),
            Self::OutOfRange => {
                formatter.write_str("session clock timestamp overflows signed milliseconds")
            }
            Self::Unavailable => formatter.write_str("session clock is unavailable"),
        }
    }
}

impl std::error::Error for SessionClockError {}

/// Injectable source of Unix-millisecond timestamps for durable Session rows
/// and events.
pub trait SessionClock: Send + Sync {
    /// Return the current time as signed Unix milliseconds.
    fn now_unix_ms(&self) -> Result<i64, SessionClockError>;
}

/// Default [`SessionClock`] backed by the operating system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl SystemClock {
    /// Construct the system clock.
    pub const fn new() -> Self {
        Self
    }
}

impl SessionClock for SystemClock {
    fn now_unix_ms(&self) -> Result<i64, SessionClockError> {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| SessionClockError::BeforeEpoch)?;
        i64::try_from(elapsed.as_millis()).map_err(|_| SessionClockError::OutOfRange)
    }
}

/// Typed failure from the normalized Session event stream.
#[derive(Debug)]
pub enum SessionEventError {
    /// The Session has no live child connection and cannot start one.
    NotStarted,
    /// No normalized event arrived within the requested wait.
    Timeout { timeout: Duration },
    /// The child transport failed or exited.
    Rpc(RpcFailure),
    /// Transcript persistence, usage buffering, or lazy startup failed.
    Launch(LaunchError),
    /// The configured [`UsageRecorder`] rejected a usage fact.
    UsageRecorder(Box<dyn std::error::Error + Send + Sync>),
}

impl PartialEq for SessionEventError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::NotStarted, Self::NotStarted) => true,
            (Self::Timeout { timeout: left }, Self::Timeout { timeout: right }) => left == right,
            (Self::Rpc(left), Self::Rpc(right)) => left == right,
            (Self::Launch(left), Self::Launch(right)) => left == right,
            (Self::UsageRecorder(left), Self::UsageRecorder(right)) => {
                left.to_string() == right.to_string()
            }
            _ => false,
        }
    }
}

impl Eq for SessionEventError {}

impl fmt::Display for SessionEventError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotStarted => formatter.write_str("session is not started"),
            Self::Timeout { timeout } => {
                write!(formatter, "session event timed out after {timeout:?}")
            }
            Self::Rpc(failure) => write!(formatter, "session RPC failure: {failure}"),
            Self::Launch(error) => write!(formatter, "session launch failure: {error}"),
            Self::UsageRecorder(error) => {
                write!(formatter, "usage recorder failed: {error}")
            }
        }
    }
}

impl std::error::Error for SessionEventError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rpc(failure) => Some(failure),
            Self::Launch(error) => Some(error),
            Self::UsageRecorder(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
enum TerminalFailure {
    Rpc(RpcFailure),
    Launch(LaunchError),
}

impl TerminalFailure {
    fn to_error(&self) -> SessionEventError {
        match self {
            Self::Rpc(failure) => SessionEventError::Rpc(failure.clone()),
            Self::Launch(error) => SessionEventError::Launch(error.clone()),
        }
    }
}

/// Ordered output already produced by a child stream segment but not yet
/// consumed by the caller.
///
/// Events and a superseded terminal failure share one queue so a crashed
/// segment's failure remains between its own events and a later child's
/// events after respawn.
enum PendingOutput {
    Event(SessionEvent),
    Failure(TerminalFailure),
}

trait SubscriptionSession {
    fn snapshot_event(&self) -> SessionEvent;
    fn next_event(&mut self, timeout: Duration) -> Result<SessionEvent, SessionEventError>;
}

impl SubscriptionSession for Session<'_> {
    fn snapshot_event(&self) -> SessionEvent {
        Session::snapshot_event(self)
    }

    fn next_event(&mut self, timeout: Duration) -> Result<SessionEvent, SessionEventError> {
        Session::next_event(self, timeout)
    }
}

/// Subscribed view of a Session event stream.
///
/// The first [`SessionSubscription::next_event`] call always returns the
/// current mid-turn `session_snapshot`; subsequent calls delegate to
/// [`Session::next_event`].
pub struct SessionSubscription<'a> {
    session: &'a mut dyn SubscriptionSession,
    snapshot_sent: bool,
}

impl SessionSubscription<'_> {
    /// Return the current session snapshot on the first call, then delegate to
    /// [`Session::next_event`] for live events.
    pub fn next_event(&mut self, timeout: Duration) -> Result<SessionEvent, SessionEventError> {
        if !self.snapshot_sent {
            self.snapshot_sent = true;
            return Ok(self.session.snapshot_event());
        }
        self.session.next_event(timeout)
    }
}

impl From<RpcFailure> for SessionEventError {
    fn from(failure: RpcFailure) -> Self {
        Self::Rpc(failure)
    }
}

impl From<LaunchError> for SessionEventError {
    fn from(error: LaunchError) -> Self {
        Self::Launch(error)
    }
}

/// Outcome of applying a resolved model-role target to a Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionTargetOutcome {
    /// The Session already matched the target; nothing changed.
    Unchanged,
    /// The Session's model or thinking level was updated in place.
    Applied,
    /// The provider changed and the child was disposed and respawned.
    Respawned,
}

/// Outcome of steering an active Session turn.
///
/// Native mid-turn steering is capability-gated by the verified OMP binary.
/// When the capability is absent the message is queued as a follow-up and
/// reported back as undelivered so the caller can account for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerOutcome {
    /// Native mid-turn steering sent the message to the live turn.
    LiveSteered,
    /// Native steering is unavailable; the message was queued as a follow-up
    /// and remains undelivered until the turn ends.
    QueuedFollowUp {
        /// The queued message, echoed without raw wire payloads.
        undelivered: String,
    },
}

/// Typed failure from a [`Session`] command method.
///
/// `Display` messages are payload-free: they never include prompt bodies,
/// custom instructions, raw frames, paths, or secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCommandError {
    /// Lazy startup or another launch-time operation failed, including model
    /// validation failures without a dedicated variant.
    Launch(LaunchError),
    /// The RPC transport failed or the child connection was disposed.
    Rpc(RpcFailure),
    /// The message was empty or whitespace-only.
    InvalidMessage,
    /// The target model id is empty or contains whitespace or control
    /// characters.
    InvalidModel,
    /// The target thinking level is not in the closed contract set.
    InvalidThinkingLevel,
    /// The requested provider differs from the Session's current provider.
    /// The caller owns disposing and respawning the Session with the new
    /// provider key; no wire command was sent and no state changed.
    ProviderChangeRequiresRespawn {
        /// Provider currently launched for this Session.
        current: Provider,
        /// Provider requested by `set_model`.
        requested: Provider,
    },
    /// Model and thinking changes apply only while the Session is idle. The
    /// Session sent no wire command and changed no state.
    NotIdle {
        /// Observed non-idle lifecycle status.
        status: SessionStatusState,
    },
    /// A prompt was accepted and its lifecycle has not yet been drained to an
    /// idle or terminal frame. The Session sent no wire command and changed
    /// no state.
    PromptInFlight,
    /// The command requires a live child, but the Session has not been started
    /// by a first prompt or dispatch. No child was spawned and no wire command
    /// was sent.
    NotStarted,
    /// `retry_last_turn` requires a retained failed user turn from a prior
    /// turn. No child was spawned and no wire command was sent.
    NoFailedTurnToRetry,
    /// The selected provider key is missing or the keychain is unavailable.
    /// No provider request, spawn, or provider switch was performed.
    AuthMissing {
        /// Provider whose key is absent or unavailable.
        provider: Provider,
    },
    /// The child answered the command with `success: false`.
    CommandRefused {
        /// Command the child refused.
        command: CommandKind,
    },
}

impl fmt::Display for SessionCommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Launch(_) => formatter.write_str("session command could not start the session"),
            Self::Rpc(failure) => write!(formatter, "session command RPC failure: {failure}"),
            Self::InvalidMessage => formatter.write_str("session message must not be empty"),
            Self::InvalidModel => formatter.write_str("invalid session model id"),
            Self::InvalidThinkingLevel => formatter.write_str("invalid session thinking level"),
            Self::ProviderChangeRequiresRespawn { .. } => {
                formatter.write_str("changing provider requires respawning the session")
            }
            Self::NotIdle { .. } => formatter.write_str("session must be idle for this command"),
            Self::PromptInFlight => formatter.write_str("session has a prompt in flight"),
            Self::NotStarted => formatter.write_str("session is not started"),
            Self::NoFailedTurnToRetry => formatter.write_str("no failed turn to retry"),
            Self::AuthMissing { .. } => formatter.write_str("provider key is missing"),
            Self::CommandRefused { command } => {
                write!(formatter, "session command {command} was refused")
            }
        }
    }
}

impl std::error::Error for SessionCommandError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Launch(error) => Some(error),
            Self::Rpc(failure) => Some(failure),
            _ => None,
        }
    }
}

impl From<LaunchError> for SessionCommandError {
    fn from(error: LaunchError) -> Self {
        match error.auth_missing_provider() {
            Some(provider) => Self::AuthMissing { provider },
            None => Self::Launch(error),
        }
    }
}

impl From<RpcFailure> for SessionCommandError {
    fn from(failure: RpcFailure) -> Self {
        Self::Rpc(failure)
    }
}

/// How a prompt send should initialize turn retention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptSendMode {
    /// A new user prompt starts a fresh turn and clears any failed-turn retry.
    FreshTurn,
    /// An explicit retry resends retained failed-turn text and suppresses the
    /// duplicate `user_message` OMP emits for the retry.
    RetryFailedTurn,
}

/// Per-turn user text and explicit-retry state.
#[derive(Debug, Default)]
struct TurnRetryState {
    /// Id of the last `user_message` event persisted to the transcript for the
    /// current turn. `turn_failed.message_id` is attributed to this persisted
    /// id instead of the raw wire `prompt_result` message id. Cleared on a clean
    /// turn completion and on child exit, disposal, or respawn; retained across
    /// a failed turn so a retry that does not duplicate its user message keeps
    /// pointing at the persisted message.
    last_persisted_user_message_id: Option<String>,
    /// Text attributed to the current turn: the prompt sent for it, updated by
    /// the latest non-empty persisted user message. Taken into `failed_text`
    /// when the turn fails so a retry can resend it even without a duplicate
    /// wire user message.
    current_text: Option<String>,
    /// Exact user text of the most recent failed turn, available to explicit
    /// retry; cleared at a clean turn boundary or when the child exits, is
    /// disposed, or respawns.
    failed_text: Option<String>,
    /// One-shot suppression for the duplicate `user_message` OMP emits when
    /// the retained failed turn is explicitly re-prompted.
    suppress_retry_user_message: bool,
}

impl TurnRetryState {
    fn clear(&mut self) {
        *self = Self::default();
    }

    fn start_prompt(&mut self, message: &str) {
        self.current_text = Some(message.to_owned());
        self.failed_text = None;
        self.suppress_retry_user_message = false;
    }

    fn start_retry(&mut self, text: &str) {
        self.current_text = Some(text.to_owned());
        self.suppress_retry_user_message = true;
    }

    fn record_user_message(&mut self, message_id: &str, text: &str) {
        self.last_persisted_user_message_id = Some(message_id.to_owned());
        if !text.is_empty() {
            self.current_text = Some(text.to_owned());
        }
    }

    fn record_turn_failed(&mut self) {
        if let Some(text) = self.current_text.take() {
            self.failed_text = Some(text);
        }
        self.suppress_retry_user_message = false;
    }

    fn clear_suppression(&mut self) {
        self.suppress_retry_user_message = false;
    }

    fn suppress_duplicate_retry_user_message(&mut self, events: &mut Vec<SessionEvent>) {
        if !self.suppress_retry_user_message {
            return;
        }
        let Some(index) = events
            .iter()
            .position(|event| matches!(event, SessionEvent::UserMessage(_)))
        else {
            return;
        };
        events.remove(index);
        self.suppress_retry_user_message = false;
    }
}

const NATIVE_RESERVATION_PREFIX: &str = "tessik-native-session-reservation:";

/// Uncommitted fresh Session generation prepared for the `start_new_session`
/// Card effect.
///
/// Preparation reserves a deterministic native session file path for a new
/// Session id under the previous Session's stable directory and produces the
/// exact [`PreparedNewSession`] facts the host needs for the atomic ledger
/// transaction, without spawning a child, performing any OMP handshake/RPC, or
/// mutating the ledger. The reservation stays held until [`Self::discard`]
/// removes it or [`Session::activate_new_session`] releases it for the
/// post-commit child launch. Dropping the generation without activation also
/// removes the reservation. No child exists before activation, so discard and
/// `Drop` cannot orphan one.
pub struct PreparedNewSessionGeneration {
    inner: Option<PreparedGenerationInner>,
}

struct PreparedGenerationInner {
    facts: PreparedNewSession,
    prepared: PreparedSession,
    reservation: NativeFileReservation,
}

/// Exclusively-created reservation for one planned native session file.
///
/// The file lives at the exact deterministic native session path recorded in
/// [`PreparedNewSession::native_session_file`] and contains a generation token
/// rather than a valid OMP session header, so an unused reservation never
/// passes native-file validation. Activation verifies the token and removes the
/// reservation immediately before spawning the fresh child, whose create-new
/// naming convention then selects the same reserved path.
struct NativeFileReservation {
    path: PathBuf,
    token: Vec<u8>,
}

impl PreparedNewSessionGeneration {
    /// Ledger facts for the prepared generation.
    pub fn facts(&self) -> &PreparedNewSession {
        &self
            .inner
            .as_ref()
            .expect("prepared session generation is active")
            .facts
    }

    /// Remove the uncommitted native session file reservation.
    pub fn discard(mut self) -> Result<(), LaunchError> {
        match self.inner.take() {
            Some(inner) => inner.discard(),
            None => Ok(()),
        }
    }

    fn into_inner(mut self) -> Option<PreparedGenerationInner> {
        self.inner.take()
    }
}

impl PreparedGenerationInner {
    fn discard(self) -> Result<(), LaunchError> {
        self.reservation.discard()
    }
}

impl Drop for PreparedNewSessionGeneration {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.take() {
            let _ = inner.discard();
        }
    }
}

impl NativeFileReservation {
    fn inspect(&self) -> Result<bool, LaunchError> {
        match fs::symlink_metadata(&self.path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Err(LaunchError::UnsafePath {
                        path: self.path.clone(),
                        reason: "native session file reservation is not a regular file",
                    });
                }
                let contents = fs::read(&self.path).map_err(|error| LaunchError::Io {
                    operation: "read native session file reservation",
                    path: self.path.clone(),
                    kind: error.kind(),
                })?;
                if contents != self.token {
                    return Err(LaunchError::UnsafePath {
                        path: self.path.clone(),
                        reason: "native session file reservation does not match",
                    });
                }
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(LaunchError::Io {
                operation: "inspect native session file reservation",
                path: self.path.clone(),
                kind: error.kind(),
            }),
        }
    }

    fn release(self) -> Result<(), LaunchError> {
        if !self.inspect()? {
            return Err(LaunchError::PreparedSessionMismatch);
        }
        remove_uncommitted_native_file(&self.path)
    }

    fn discard(self) -> Result<(), LaunchError> {
        if !self.inspect()? {
            return Ok(());
        }
        remove_uncommitted_native_file(&self.path)
    }
}

/// An open OMP Session whose child spawns lazily on the first prompt or
/// dispatch.
///
/// Construction via [`Session::open`] prepares isolated `0700`/`0600` files
/// and validates the supplied host tool definitions without spawning. The
/// adapter never owns a Mind or Drone host tool catalog; callers supply the
/// complete definition set from core, and [`Session::set_host_tools`] replaces
/// the whole map on every call.
pub struct Session<'a> {
    prepared: PreparedSession,
    /// Static system prompt text needed to prepare a fresh Session generation
    /// under the same stable session directory.
    system_prompt: String,
    model: SessionModel,
    host: HostEnvironment,
    binary: VerifiedOmpBinary,
    keychain: &'a dyn Keychain,
    ledger: Arc<dyn SessionLedger>,
    limits: RpcLimits,
    host_tools: Vec<Value>,
    host_tool_names: Vec<String>,
    host_tool_bridge: Arc<HostToolBridge>,
    redactor: Redactor,
    connection: Option<RpcConnection>,
    tessik_home: PathBuf,
    stamp: ResumeStamp,
    session_dir: String,
    session_id: String,
    current_row: Option<SessionRecord>,
    normalizer: SessionNormalizer,
    pending_outputs: VecDeque<PendingOutput>,
    /// Last emitted steering snapshot. Adapter-owned counts start at zero and
    /// count accepted follow-up commands since the last authoritative OMP
    /// `queue_update`; it exists only to suppress identical consecutive
    /// snapshots.
    last_steering: Option<SessionSteeringUpdated>,
    prompt_in_flight: bool,
    /// User text, persisted message id, and explicit-retry state for the
    /// current or most recently failed turn.
    turn_retry: TurnRetryState,
    pending_usage: Vec<UsageFact>,
    recorded_usage_keys: HashSet<(String, String)>,
    usage_recorder: Option<Box<dyn UsageRecorder>>,
    clock: Arc<dyn SessionClock>,
    drone_id: Option<String>,
    terminal: Option<TerminalFailure>,
    terminal_reported: bool,
    /// Host-applied model switches whose inbound OMP `model_changed` echoes
    /// must be suppressed once when they match provider, model, and thinking
    /// level (absent inbound thinking level also matches).
    suppressed_model_echoes: Vec<SessionModel>,
}

impl<'a> Session<'a> {
    /// Prepare a Session's files and construct an open, unspawned Session.
    ///
    /// This validates the complete core-supplied host tool definitions before
    /// touching disk, stores their validated names, computes the resume
    /// stamp, resolves any persisted current Session row without writing or
    /// spawning (a closed row redirects to the open row for its stable
    /// session directory, and an absent id may name that stable directory
    /// directly), prepares the Session files under the stable directory key,
    /// and performs no child spawn.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        request: SessionRequest<'_>,
        host: HostEnvironment,
        binary: VerifiedOmpBinary,
        keychain: &'a dyn Keychain,
        host_tools: Vec<Value>,
        host_tool_handler: Arc<dyn HostToolHandler>,
        ledger: Arc<dyn SessionLedger>,
        limits: RpcLimits,
    ) -> Result<Self, LaunchError> {
        let host_tool_names = validate_host_tools(&host_tools).map_err(LaunchError::Rpc)?;
        validate_session_id(request.session_id)?;
        if let Some(drone_id) = request.drone_id {
            validate_drone_id(drone_id)?;
        }
        let stamp = compute_resume_stamp(request.system_prompt, &request.profile, &host_tools)
            .map_err(LaunchError::ResumeStamp)?;
        let current_row = match ledger
            .get_session(request.session_id)
            .map_err(LaunchError::SessionLedger)?
        {
            Some(row) if row.status == SessionRowStatus::Open => Some(row),
            Some(row) => match ledger
                .get_open_session_by_dir(&row.session_dir)
                .map_err(LaunchError::SessionLedger)?
            {
                Some(open) => Some(open),
                None => return Err(LaunchError::SessionRowClosed),
            },
            None => ledger
                .get_open_session_by_dir(request.session_id)
                .map_err(LaunchError::SessionLedger)?,
        };
        let session_dir = current_row
            .as_ref()
            .map(|row| row.session_dir.clone())
            .unwrap_or_else(|| request.session_id.to_owned());
        let session_id = current_row
            .as_ref()
            .map(|row| row.id.clone())
            .unwrap_or_else(|| request.session_id.to_owned());
        let tessik_home = request.tessik_home.to_path_buf();
        let prepared = prepare_session_for_dir_key(&request, &session_dir)?;
        let mut redactor = Redactor::default();
        let account = prepared.model().provider_account();
        if !account.is_empty() {
            // Register the loaded provider secret so it can never reappear in
            // redacted error text or child stderr logs. Missing keys stay
            // unregistered and fail later at spawn with the existing typed
            // LaunchError.
            if let Ok(secret) = keychain.load(account) {
                redactor.register_secret(secret);
            }
        }
        let host_tool_bridge = Arc::new(HostToolBridge::new(
            host_tool_handler,
            redactor.clone(),
            prepared.profile().kind(),
            &limits,
        ));
        let normalizer = SessionNormalizer::new(session_id.clone(), redactor.clone());
        let model = prepared.model().clone();
        let system_prompt = request.system_prompt.to_owned();
        Ok(Self {
            prepared,
            system_prompt,
            model,
            host,
            binary,
            keychain,
            ledger,
            limits,
            host_tools,
            host_tool_names,
            host_tool_bridge,
            redactor,
            connection: None,
            tessik_home,
            stamp,
            session_dir,
            normalizer,
            session_id,
            current_row,
            pending_outputs: VecDeque::new(),
            last_steering: None,
            prompt_in_flight: false,
            turn_retry: TurnRetryState::default(),
            pending_usage: Vec::new(),
            recorded_usage_keys: HashSet::new(),
            usage_recorder: None,
            clock: Arc::new(SystemClock),
            drone_id: request.drone_id.map(str::to_owned),
            terminal: None,
            terminal_reported: false,
            suppressed_model_echoes: Vec::new(),
        })
    }

    /// Prepared isolated Session files and metadata.
    pub fn prepared(&self) -> &PreparedSession {
        &self.prepared
    }

    /// Current validated model selection for the Session.
    ///
    /// Initialized from the prepared request model and updated only after a
    /// successful [`Session::set_model`], [`Session::set_thinking_level`], or
    /// [`Session::apply_role_target`]. Provider changes through `set_model`
    /// require caller-owned respawn; `apply_role_target` respawns directly.
    pub fn model(&self) -> &SessionModel {
        &self.model
    }

    /// Complete host tool definitions currently supplied by core.
    pub fn host_tools(&self) -> &[Value] {
        &self.host_tools
    }

    /// Current observable lifecycle state without spawning or mutating.
    pub fn state(&self) -> SessionState {
        if self.connection.is_some() {
            SessionState::Started
        } else {
            SessionState::Prepared
        }
    }

    /// Whether a live child connection is currently held.
    ///
    /// Consulting this never spawns a child.
    pub fn is_spawned(&self) -> bool {
        self.connection.is_some()
    }

    /// Active Session row id, updated when a renewal opens a new row.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Stable Session directory key reused across renewals.
    pub fn session_dir(&self) -> &str {
        &self.session_dir
    }

    /// Prepare a fresh Session generation for the `start_new_session` Card
    /// effect without mutating the Session ledger or launching OMP.
    ///
    /// Requires the current Session row to be open. Computes the same stable
    /// `session_dir`, a newly generated Session id, resume stamp/hashes, cwd,
    /// timestamp, and a deterministic native session file reference distinct
    /// from the previous generation's file. The planned path is exclusively
    /// reserved on disk so concurrent preparations cannot collide and an
    /// unused generation can be cleaned up. Preparation performs no child
    /// spawn, no OMP handshake/RPC, and no external launch work. The returned
    /// [`PreparedNewSessionGeneration`] is either discarded or activated after
    /// the ledger transaction commits.
    pub fn prepare_new_session(&self) -> Result<PreparedNewSessionGeneration, LaunchError> {
        let previous = match &self.current_row {
            Some(row) if row.status == SessionRowStatus::Open => row.clone(),
            Some(_) => return Err(LaunchError::SessionRowClosed),
            None => return Err(LaunchError::SessionLedger(SessionLedgerError::NotFound)),
        };
        let cwd = self.cwd_string()?;
        let stamp = compute_resume_stamp(
            &self.system_prompt,
            self.prepared.profile(),
            &self.host_tools,
        )
        .map_err(LaunchError::ResumeStamp)?;
        let created_at_ms = self.now_unix_ms()?;
        let new_session_id = new_session_id();
        validate_session_id(&new_session_id)?;
        let effective_drone_id = previous.drone_id.as_deref().or(self.drone_id.as_deref());
        let new_request = SessionRequest::new(
            &self.tessik_home,
            &new_session_id,
            *self.prepared.profile(),
            &self.model,
            &self.system_prompt,
            if self.prepared.profile().is_drone() {
                Some(self.prepared.cwd())
            } else {
                None
            },
        )
        .with_drone_id(effective_drone_id);
        let prepared = prepare_session_for_dir_key(&new_request, &self.session_dir)?;
        let (native_session_file, reservation) = reserve_planned_native_file(
            &self.tessik_home,
            &self.session_dir,
            &previous.native_session_file,
            &new_session_id,
        )?;
        let facts = PreparedNewSession {
            previous_session_id: previous.id,
            id: new_session_id,
            kind: self.prepared.profile().kind(),
            session_dir: self.session_dir.clone(),
            native_session_file,
            stamp: stamp.stamp,
            prompt_hash: stamp.prompt_hash,
            tools_hash: stamp.tools_hash,
            cwd,
            created_at_ms,
        };
        Ok(PreparedNewSessionGeneration {
            inner: Some(PreparedGenerationInner {
                facts,
                prepared,
                reservation,
            }),
        })
    }

    /// Adopt a prepared fresh Session generation after the ledger committed
    /// the renewal for the `start_new_session` effect.
    ///
    /// Validates that the prepared generation belongs to this Session's
    /// previous generation, releases the reserved native file path, spawns and
    /// handshakes the fresh child with no `--resume` post-commit, and requires
    /// OMP's reported `sessionFile` to match the reserved reference. Any spawn,
    /// handshake, normalization, mismatch, or reservation failure disposes the
    /// fresh child, removes newly created uncommitted artifacts, leaves the
    /// previous child untouched, and fails closed. On success it disposes the
    /// old child without queueing a terminated transition for the new
    /// conversation, installs the fresh child, prepared files, new Session id,
    /// and open Session row, and retries the retained failed turn once when one
    /// is held. The retry uses the existing failed-turn suppression so the
    /// shared append-only transcript keeps one `user_message`. A mismatched
    /// generation is discarded and fails closed without spawning.
    pub fn activate_new_session(
        &mut self,
        prepared: PreparedNewSessionGeneration,
    ) -> Result<(), SessionCommandError> {
        let current_stamp = match compute_resume_stamp(
            &self.system_prompt,
            self.prepared.profile(),
            &self.host_tools,
        ) {
            Ok(stamp) => stamp,
            Err(error) => {
                let _ = prepared.discard();
                return Err(LaunchError::ResumeStamp(error).into());
            }
        };
        let cwd = match self.cwd_string() {
            Ok(cwd) => cwd,
            Err(error) => {
                let _ = prepared.discard();
                return Err(error.into());
            }
        };
        let Some(inner) = prepared.into_inner() else {
            return Err(SessionCommandError::Launch(
                LaunchError::PreparedSessionMismatch,
            ));
        };
        let PreparedGenerationInner {
            facts,
            prepared: prepared_session,
            reservation,
        } = inner;
        if facts.previous_session_id != self.session_id
            || facts.session_dir != self.session_dir
            || facts.kind != self.prepared.profile().kind()
            || facts.cwd != cwd
            || prepared_session.profile() != self.prepared.profile()
            || prepared_session.cwd() != self.prepared.cwd()
            || prepared_session.model() != &self.model
            || facts.stamp != current_stamp.stamp
            || facts.prompt_hash != current_stamp.prompt_hash
            || facts.tools_hash != current_stamp.tools_hash
        {
            let _ = PreparedGenerationInner {
                facts,
                prepared: prepared_session,
                reservation,
            }
            .discard();
            return Err(SessionCommandError::Launch(
                LaunchError::PreparedSessionMismatch,
            ));
        }
        let expected_native_path = match resolve_native_session_file(
            &self.tessik_home,
            &self.session_dir,
            &facts.native_session_file,
        ) {
            Ok(path) => path,
            Err(error) => {
                let _ = PreparedGenerationInner {
                    facts,
                    prepared: prepared_session,
                    reservation,
                }
                .discard();
                return Err(LaunchError::NativeFileRef(error).into());
            }
        };
        if expected_native_path != reservation.path {
            let _ = PreparedGenerationInner {
                facts,
                prepared: prepared_session,
                reservation,
            }
            .discard();
            return Err(SessionCommandError::Launch(
                LaunchError::PreparedSessionMismatch,
            ));
        }
        reservation.release()?;
        let snapshot = NativeDirSnapshot::capture(&self.prepared.paths().native_session_dir);
        let started = match self.spawn_and_handshake_for(&prepared_session, None) {
            Ok(started) => started,
            Err(error) => {
                snapshot.cleanup_new_jsonl_files();
                return Err(error.into());
            }
        };
        let normalized = match started.normalize(&self.tessik_home, &self.session_dir) {
            Ok(normalized) => normalized,
            Err(error) => {
                snapshot.cleanup_new_jsonl_files();
                return Err(error.into());
            }
        };
        if normalized.native_session_file != facts.native_session_file {
            normalized.connection.dispose();
            snapshot.cleanup_new_jsonl_files();
            return Err(SessionCommandError::Launch(
                LaunchError::NativeFileNotRenewed,
            ));
        }
        let native_path = match resolve_native_session_file(
            &self.tessik_home,
            &self.session_dir,
            &normalized.native_session_file,
        ) {
            Ok(path) => path,
            Err(error) => {
                normalized.connection.dispose();
                snapshot.cleanup_new_jsonl_files();
                return Err(LaunchError::NativeFileRef(error).into());
            }
        };
        if native_path != expected_native_path
            || snapshot.contains(&native_path)
            || self
                .current_row
                .as_ref()
                .is_some_and(|row| normalized.native_session_file == row.native_session_file)
        {
            normalized.connection.dispose();
            snapshot.cleanup_new_jsonl_files();
            return Err(SessionCommandError::Launch(
                LaunchError::NativeFileNotRenewed,
            ));
        }
        let NormalizedStart { connection, .. } = normalized;
        let previous_drone_id = self
            .current_row
            .as_ref()
            .and_then(|row| row.drone_id.clone())
            .or_else(|| self.drone_id.clone());
        let retained_user_message_id = self.turn_retry.last_persisted_user_message_id.clone();
        let retained_failed_text = self.turn_retry.failed_text.clone();

        self.prompt_in_flight = false;
        self.host_tool_bridge
            .cancel_all(HostToolCancelReason::Disposed);
        if let Some(old_connection) = self.connection.take() {
            old_connection.dispose();
        }
        self.terminal = None;
        self.terminal_reported = false;
        self.pending_outputs.clear();
        self.last_steering = None;
        self.suppressed_model_echoes.clear();
        self.normalizer.mark_restarted();

        self.prepared = prepared_session;
        self.stamp = ResumeStamp {
            stamp: facts.stamp.clone(),
            prompt_hash: facts.prompt_hash.clone(),
            tools_hash: facts.tools_hash.clone(),
        };
        self.session_dir = facts.session_dir.clone();
        self.session_id = facts.id.clone();
        self.drone_id = previous_drone_id.clone();
        self.current_row = Some(SessionRecord {
            id: facts.id.clone(),
            kind: facts.kind,
            drone_id: previous_drone_id,
            session_dir: facts.session_dir.clone(),
            native_session_file: facts.native_session_file.clone(),
            stamp: facts.stamp.clone(),
            prompt_hash: facts.prompt_hash.clone(),
            tools_hash: facts.tools_hash.clone(),
            cwd: facts.cwd.clone(),
            status: SessionRowStatus::Open,
            created_at_ms: facts.created_at_ms,
            updated_at_ms: facts.created_at_ms,
            closed_at_ms: None,
        });
        self.connection = Some(connection);

        self.turn_retry = TurnRetryState::default();
        self.turn_retry.last_persisted_user_message_id = retained_user_message_id;
        self.turn_retry.failed_text = retained_failed_text;
        if self.turn_retry.failed_text.is_some()
            && let Err(error) = self.retry_last_turn()
        {
            self.host_tool_bridge
                .cancel_all(HostToolCancelReason::Disposed);
            if let Some(connection) = self.connection.take() {
                connection.dispose();
            }
            self.prompt_in_flight = false;
            snapshot.cleanup_new_jsonl_files();
            return Err(error);
        }
        Ok(())
    }

    /// Single lazy-spawn gate called before the first prompt or dispatch sends
    /// any command.
    ///
    /// A persisted open row resumes its native session file when the resume
    /// stamp, kind, working directory, and native file are all valid; any
    /// mismatch or missing/corrupt file spawns a fresh Session in the same
    /// directory and atomically renews the ledger row. A failed resume retries
    /// once as a fresh session. Without a persisted row, the first call opens
    /// a fresh initial row. While a child is live this reuses the verified
    /// connection; after a crash or disposal it spawns a fresh child through
    /// the same resume/renewal rules, resetting the live status and steering
    /// dedup for the new child. Any undelivered events and terminal failure of
    /// the previous child remain queued in order ahead of the new stream. Any
    /// spawn or handshake failure disposes the child before returning and
    /// performs no ledger mutation.
    ///
    /// This is only the gate; caller-issued Mind prompts (and lifecycle
    /// dispatch prompts for Drones) may reach it.
    fn ensure_started(&mut self) -> Result<(), LaunchError> {
        if self.connection.is_some() {
            return Ok(());
        }
        let result = match self.current_row.clone() {
            None => self.start_initial_fresh(),
            Some(row) => {
                if row.status != SessionRowStatus::Open {
                    return Err(LaunchError::SessionRowClosed);
                }
                self.start_existing_session(&row)
            }
        };
        result?;
        // The fresh child's stream begins after everything the previous child
        // already produced: keep queued events, and turn an unobserved previous
        // terminal failure into an ordered barrier ahead of the new child's
        // events. A failure already returned to the caller is not replayed.
        if let Some(failure) = self.terminal.take()
            && !self.terminal_reported
        {
            self.pending_outputs
                .push_back(PendingOutput::Failure(failure));
        }
        self.terminal_reported = false;
        self.prompt_in_flight = false;
        self.turn_retry.clear();
        self.last_steering = None;
        self.suppressed_model_echoes.clear();
        self.normalizer.mark_restarted();
        Ok(())
    }

    fn start_initial_fresh(&mut self) -> Result<(), LaunchError> {
        let cwd = self.cwd_string()?;
        let created_at_ms = self.now_unix_ms()?;
        let started = self.spawn_and_handshake(None)?;
        let NormalizedStart {
            connection,
            native_session_file,
        } = started.normalize(&self.tessik_home, &self.session_dir)?;
        let record = OpenSessionRecord {
            id: self.session_id.clone(),
            kind: self.prepared.profile().kind(),
            drone_id: self.drone_id.clone(),
            session_dir: self.session_dir.clone(),
            native_session_file,
            stamp: self.stamp.stamp.clone(),
            prompt_hash: self.stamp.prompt_hash.clone(),
            tools_hash: self.stamp.tools_hash.clone(),
            cwd,
            created_at_ms,
        };
        if let Err(error) = validate_open_session_record(&record) {
            connection.dispose();
            return Err(LaunchError::SessionLedger(error));
        }
        let row = match self.ledger.open_session(record) {
            Ok(row) => row,
            Err(error) => {
                connection.dispose();
                return Err(LaunchError::SessionLedger(error));
            }
        };
        self.install_open_row(row, connection);
        Ok(())
    }

    fn start_existing_session(&mut self, row: &SessionRecord) -> Result<(), LaunchError> {
        let current_cwd = self.cwd_string()?;
        let (stored_path, native_status) = match resolve_native_session_file(
            &self.tessik_home,
            &row.session_dir,
            &row.native_session_file,
        ) {
            Ok(path) => {
                let status = inspect_native_session_file(&path);
                (Some(path), status)
            }
            Err(_) => (None, NativeFileStatus::Corrupt),
        };
        let stored = StoredResumeState {
            stamp: row.stamp.as_str(),
            prompt_hash: row.prompt_hash.as_str(),
            tools_hash: row.tools_hash.as_str(),
            kind: row.kind,
            cwd: row.cwd.as_str(),
        };
        let reason = classify_renewal(
            &stored,
            &self.stamp,
            self.prepared.profile().kind(),
            &current_cwd,
            native_status,
        );
        match (reason, stored_path) {
            (None, Some(path)) => match self.try_resume(row, &path) {
                Ok(connection) => {
                    self.connection = Some(connection);
                    Ok(())
                }
                Err(cause) => self.renew_fresh(
                    row,
                    SessionRenewedReason::FileCorrupt,
                    Some(cause),
                    &current_cwd,
                ),
            },
            (Some(reason), _) => self.renew_fresh(row, reason, None, &current_cwd),
            (None, None) => {
                // `classify_renewal` returns `None` only for a valid native
                // file, which requires a resolved stored path. Fail closed by
                // renewing if that invariant is ever violated.
                self.renew_fresh(row, SessionRenewedReason::FileCorrupt, None, &current_cwd)
            }
        }
    }

    fn renew_fresh(
        &mut self,
        previous: &SessionRecord,
        reason: SessionRenewedReason,
        resume_failure: Option<SessionRenewedResumeFailure>,
        current_cwd: &str,
    ) -> Result<(), LaunchError> {
        let created_at_ms = self.now_unix_ms()?;
        let started = self.spawn_and_handshake(None)?;
        self.complete_renewal(
            previous,
            started,
            reason,
            resume_failure,
            current_cwd,
            created_at_ms,
        )
    }

    fn try_resume(
        &self,
        row: &SessionRecord,
        stored_path: &Path,
    ) -> Result<RpcConnection, SessionRenewedResumeFailure> {
        let started = match self.spawn_and_handshake(Some(stored_path)) {
            Ok(started) => started,
            Err(error) => return Err(resume_failure_from_launch(error)),
        };
        let normalized = stored_native_file_ref(
            &self.tessik_home,
            &row.session_dir,
            started.reported_session_file.as_str(),
        );
        match normalized {
            Ok(normalized) if normalized == row.native_session_file => Ok(started.connection),
            Ok(_) => {
                started.connection.dispose();
                Err(SessionRenewedResumeFailure::ReportedFileMismatch)
            }
            Err(error) => {
                started.connection.dispose();
                Err(resume_failure_from_native_ref(error))
            }
        }
    }

    fn complete_renewal(
        &mut self,
        previous: &SessionRecord,
        started: StartedSession,
        reason: SessionRenewedReason,
        resume_failure: Option<SessionRenewedResumeFailure>,
        current_cwd: &str,
        created_at_ms: i64,
    ) -> Result<(), LaunchError> {
        let NormalizedStart {
            connection,
            native_session_file,
        } = started.normalize(&self.tessik_home, &previous.session_dir)?;
        if native_session_file == previous.native_session_file {
            connection.dispose();
            return Err(LaunchError::NativeFileNotRenewed);
        }
        let renewal = RenewSessionRecord {
            previous_session_id: previous.id.clone(),
            id: new_session_id(),
            kind: self.prepared.profile().kind(),
            session_dir: previous.session_dir.clone(),
            native_session_file,
            stamp: self.stamp.stamp.clone(),
            prompt_hash: self.stamp.prompt_hash.clone(),
            tools_hash: self.stamp.tools_hash.clone(),
            cwd: current_cwd.to_owned(),
            reason,
            resume_failure,
            created_at_ms,
        };
        let outcome = match self.ledger.renew_session(renewal) {
            Ok(outcome) => outcome,
            Err(error) => {
                connection.dispose();
                return Err(LaunchError::SessionLedger(error));
            }
        };
        self.install_open_row(outcome.current, connection);
        Ok(())
    }

    fn spawn_and_handshake(&self, resume: Option<&Path>) -> Result<StartedSession, LaunchError> {
        self.spawn_and_handshake_for(&self.prepared, resume)
    }

    fn spawn_and_handshake_for(
        &self,
        prepared: &PreparedSession,
        resume: Option<&Path>,
    ) -> Result<StartedSession, LaunchError> {
        let plan = LaunchPlan::with_resume(prepared, &self.host, resume);
        let connection = plan.spawn(
            &self.binary,
            self.keychain,
            self.limits.clone(),
            self.redactor.clone(),
        )?;
        match perform_open_handshake(
            &connection,
            *prepared.profile(),
            &self.host_tools,
            &self.host_tool_names,
            &self.limits,
        ) {
            Ok(outcome) => Ok(StartedSession {
                connection,
                reported_session_file: outcome.reported_session_file,
            }),
            Err(failure) => {
                connection.dispose();
                Err(LaunchError::Rpc(failure))
            }
        }
    }

    fn now_unix_ms(&self) -> Result<i64, LaunchError> {
        let value = self.clock.now_unix_ms().map_err(LaunchError::Clock)?;
        if value < 0 {
            return Err(LaunchError::Clock(SessionClockError::BeforeEpoch));
        }
        Ok(value)
    }

    fn install_open_row(&mut self, row: SessionRecord, connection: RpcConnection) {
        self.session_id = row.id.clone();
        self.current_row = Some(row);
        self.connection = Some(connection);
        self.last_steering = None;
    }

    fn cwd_string(&self) -> Result<String, LaunchError> {
        let cwd = self.prepared.cwd();
        cwd.to_str()
            .map(str::to_owned)
            .ok_or_else(|| LaunchError::InvalidPath {
                path: cwd.to_path_buf(),
                reason: "working directory is not valid UTF-8",
            })
    }

    /// Replace the complete host tool definition set.
    ///
    /// Validation runs once before any state change or wire traffic. A
    /// rejected definition never spawns, never mutates the stored set, and is
    /// never sent to the child. Before the child starts this stores the
    /// validated complete set and never spawns. When already started it sends
    /// the complete new set (the adapter never merges or caches a partial
    /// map), re-verifies the exact returned `toolNames` and every canonical
    /// schema hash in `dumpTools`, and disposes the child fail-closed on any
    /// mismatch.
    pub fn set_host_tools(&mut self, host_tools: Vec<Value>) -> Result<(), LaunchError> {
        let host_tool_names = validate_host_tools(&host_tools).map_err(LaunchError::Rpc)?;
        let result = match self.connection.as_ref() {
            Some(connection) => install_and_verify_host_tools(
                connection,
                *self.prepared.profile(),
                &host_tools,
                &host_tool_names,
            ),
            None => Ok(()),
        };
        if let Err(failure) = result {
            self.dispose();
            return Err(LaunchError::Rpc(failure));
        }
        self.host_tools = host_tools;
        self.host_tool_names = host_tool_names;
        Ok(())
    }

    /// Install the usage recorder called once per new assistant message id
    /// reporting usage.
    pub fn set_usage_recorder(&mut self, recorder: Box<dyn UsageRecorder>) {
        self.usage_recorder = Some(recorder);
    }

    /// Replace the clock used for durable Session row and event timestamps.
    pub fn set_clock(&mut self, clock: Arc<dyn SessionClock>) {
        self.clock = clock;
    }

    /// Drain buffered usage facts accumulated while no recorder was configured.
    pub fn take_usage_facts(&mut self) -> Vec<UsageFact> {
        std::mem::take(&mut self.pending_usage)
    }

    /// Typed audit entries recorded for built-in tool execution frames.
    pub fn tool_audits(&self) -> &[ToolAuditEntry] {
        self.normalizer.tool_audits()
    }

    /// Subscribe to the normalized Session event stream.
    ///
    /// The returned subscription always yields the current session snapshot
    /// as its first payload, then delegates to [`Session::next_event`].
    pub fn subscribe(&mut self) -> SessionSubscription<'_> {
        SessionSubscription {
            session: self,
            snapshot_sent: false,
        }
    }

    /// Return the next normalized Session event, consuming raw frames
    /// internally and appending persisted events to the Session transcript.
    ///
    /// Never spawns: a Prepared Session with no child connection returns
    /// [`SessionEventError::NotStarted`] until a prompt or dispatch starts the
    /// child. Live-only events are returned without touching the transcript.
    /// Raw frames that normalize to nothing are skipped while the overall
    /// timeout deadline is honored. When the child exits or the connection
    /// reaches a terminal error, a live-only `session_status{exited}` event is
    /// queued before the terminal error is propagated.
    pub fn next_event(&mut self, timeout: Duration) -> Result<SessionEvent, SessionEventError> {
        if let Some(output) = self.pop_pending_output() {
            return output;
        }
        if let Some(error) = self.report_terminal() {
            return Err(error);
        }
        if self.connection.is_none() {
            return Err(SessionEventError::NotStarted);
        }
        let deadline = Instant::now().checked_add(timeout);
        loop {
            if let Some(output) = self.pop_pending_output() {
                return output;
            }
            if let Some(error) = self.report_terminal() {
                return Err(error);
            }
            self.expire_host_tool_calls();
            let now = Instant::now();
            let remaining = match deadline {
                Some(deadline) => {
                    if now >= deadline {
                        return Err(SessionEventError::Timeout { timeout });
                    }
                    deadline.saturating_duration_since(now)
                }
                None => timeout,
            };
            let wait = match self.host_tool_bridge.next_deadline() {
                Some(host_deadline) => remaining.min(host_deadline.saturating_duration_since(now)),
                None => remaining,
            };
            if wait.is_zero() {
                continue;
            }
            let result = {
                let Some(connection) = self.connection.as_ref() else {
                    return Err(SessionEventError::NotStarted);
                };
                connection.recv_frame_timeout(wait)
            };
            match result {
                Ok(Some(frame)) => match frame.get("type").and_then(Value::as_str) {
                    Some(HOST_TOOL_CALL_FRAME_TYPE) => {
                        if let Some(connection) = self.connection.as_ref() {
                            let handle = connection.handle();
                            HostToolBridge::submit_frame(&self.host_tool_bridge, &frame, &handle);
                        }
                    }
                    Some(HOST_TOOL_CANCEL_FRAME_TYPE) => {
                        self.host_tool_bridge.handle_cancel_frame(&frame);
                    }
                    Some(HOST_TOOL_UPDATE_FRAME_TYPE) => {}
                    _ => {
                        let frame_type = frame.get("type").and_then(Value::as_str);
                        if frame_type == Some(PROMPT_RESULT_FRAME_TYPE) {
                            let prompt_failed =
                                frame.get("status").and_then(Value::as_str) == Some("error");
                            let settled = frame.get(SESSION_SETTLED_FIELD).and_then(Value::as_bool)
                                == Some(true);
                            if prompt_failed || settled {
                                self.prompt_in_flight = false;
                            }
                        }
                        if matches!(
                            frame_type,
                            Some(TURN_END_FRAME_TYPE)
                                | Some(AGENT_END_FRAME_TYPE)
                                | Some(SESSION_SETTLED_FRAME_TYPE)
                        ) {
                            self.prompt_in_flight = false;
                        }
                        if matches!(
                            frame_type,
                            Some(PROMPT_RESULT_FRAME_TYPE)
                                | Some(TURN_END_FRAME_TYPE)
                                | Some(AGENT_END_FRAME_TYPE)
                                | Some(SESSION_SETTLED_FRAME_TYPE)
                        ) {
                            // A turn boundary ends any pending retry batch so a
                            // missing user_message frame cannot swallow a later
                            // unrelated turn's user message.
                            self.turn_retry.clear_suppression();
                        }
                        let batch = self.normalizer.normalize(&frame);
                        let mut batch_events = batch.events;
                        self.turn_retry
                            .suppress_duplicate_retry_user_message(&mut batch_events);
                        // The failed turn's message id must reference a user
                        // message actually persisted in the normalized
                        // transcript; the raw wire prompt_result id is never
                        // persisted. Attribute each failure to the latest
                        // persisted user message at its position in this
                        // batch, since the batch is persisted atomically
                        // before live queueing.
                        rewrite_turn_failed_message_ids(
                            &mut batch_events,
                            self.turn_retry.last_persisted_user_message_id.as_deref(),
                        );
                        let mut events = Vec::with_capacity(batch_events.len());
                        for event in batch_events {
                            if let SessionEvent::ModelChanged(payload) = &event
                                && !self.suppressed_model_echoes.is_empty()
                            {
                                let matched =
                                    self.suppressed_model_echoes.iter().position(|expected| {
                                        payload.provider == expected.provider
                                            && payload.model_id == expected.model_id
                                            && payload.thinking_level.is_none_or(|level| {
                                                level == expected.thinking_level
                                            })
                                    });
                                if let Some(index) = matched {
                                    self.suppressed_model_echoes.remove(index);
                                    continue;
                                }
                                self.suppressed_model_echoes.clear();
                            }
                            match &event {
                                SessionEvent::SteeringUpdated(snapshot) => {
                                    // Suppress only identical consecutive
                                    // snapshots; any changed count emits.
                                    if self.last_steering.as_ref() == Some(snapshot) {
                                        continue;
                                    }
                                    self.last_steering = Some(*snapshot);
                                }
                                SessionEvent::TurnFailed(_) => {
                                    self.prompt_in_flight = false;
                                }
                                SessionEvent::SessionStatus(payload)
                                    if matches!(
                                        payload.state,
                                        SessionStatusState::Idle | SessionStatusState::Exited
                                    ) =>
                                {
                                    self.prompt_in_flight = false;
                                }
                                _ => {}
                            }
                            events.push(event);
                        }
                        if !events.is_empty() {
                            append_transcript_events(self.prepared.paths(), &events)?;
                            let has_turn_failed = events
                                .iter()
                                .any(|event| matches!(event, SessionEvent::TurnFailed(_)));
                            for event in &events {
                                match event {
                                    SessionEvent::UserMessage(payload) => {
                                        // Last persisted wins, including a
                                        // steering user message delivered
                                        // mid-turn.
                                        self.turn_retry.record_user_message(
                                            &payload.message_id,
                                            &payload.text,
                                        );
                                    }
                                    SessionEvent::TurnFailed(_) => {
                                        self.turn_retry.record_turn_failed();
                                    }
                                    SessionEvent::SessionStatus(payload)
                                        if payload.state == SessionStatusState::Idle
                                            && !has_turn_failed =>
                                    {
                                        // A clean turn end starts a new turn;
                                        // a failed turn keeps the retained
                                        // user message id so a retry without a
                                        // duplicate user message still
                                        // attributes its failure.
                                        self.turn_retry.clear();
                                    }
                                    SessionEvent::SessionStatus(payload)
                                        if payload.state == SessionStatusState::Exited =>
                                    {
                                        self.turn_retry.clear_suppression();
                                    }
                                    _ => {}
                                }
                            }
                            self.pending_outputs
                                .extend(events.into_iter().map(PendingOutput::Event));
                        }
                        if let Some(usage) = batch.usage {
                            self.record_usage(usage)?;
                        }
                    }
                },
                Ok(None) => {
                    if deadline.is_none() && wait == remaining {
                        return Err(SessionEventError::Timeout { timeout });
                    }
                }
                Err(failure) => {
                    self.handle_terminal(TerminalFailure::Rpc(failure));
                }
            }
        }
    }

    fn pop_pending_output(&mut self) -> Option<Result<SessionEvent, SessionEventError>> {
        match self.pending_outputs.pop_front()? {
            PendingOutput::Event(event) => Some(Ok(event)),
            PendingOutput::Failure(failure) => Some(Err(failure.to_error())),
        }
    }

    fn report_terminal(&mut self) -> Option<SessionEventError> {
        let error = self.terminal.as_ref()?.to_error();
        self.terminal_reported = true;
        Some(error)
    }

    fn expire_host_tool_calls(&self) {
        if self.host_tool_bridge.pending_count() == 0 {
            return;
        }
        let Some(connection) = self.connection.as_ref() else {
            return;
        };
        let handle = connection.handle();
        self.host_tool_bridge.expire_due(Instant::now(), &handle);
    }

    fn record_usage(&mut self, mut usage: UsageFact) -> Result<(), SessionEventError> {
        usage.session_id = self.session_id.clone();
        let key = (usage.session_id.clone(), usage.message_id.clone());
        if self.recorded_usage_keys.contains(&key) {
            return Ok(());
        }
        if let Some(recorder) = self.usage_recorder.as_mut() {
            recorder
                .record_usage(usage)
                .map_err(SessionEventError::UsageRecorder)?;
            self.recorded_usage_keys.insert(key);
        } else {
            self.recorded_usage_keys.insert(key);
            self.pending_usage.push(usage);
        }
        Ok(())
    }

    /// First-payload snapshot helper for a mid-turn resubscribe.
    pub fn snapshot_event(&self) -> SessionEvent {
        self.normalizer.snapshot_event()
    }

    /// Current normalized lifecycle status of the Session stream.
    pub fn status(&self) -> SessionStatusState {
        self.normalizer.status()
    }

    /// Number of host tool calls currently pending in workers.
    pub fn pending_host_tool_calls(&self) -> usize {
        self.host_tool_bridge.pending_count()
    }

    /// Drain typed host tool failures recorded since the last call.
    pub fn take_host_tool_failures(&mut self) -> Vec<HostToolFailure> {
        self.host_tool_bridge.take_failures()
    }

    /// Send one user prompt over the live connection and initialize turn
    /// retention for a fresh turn or an explicit retry.
    fn send_turn_prompt(
        &mut self,
        message: &str,
        mode: PromptSendMode,
    ) -> Result<(), SessionCommandError> {
        self.ensure_started()?;
        let connection = self
            .connection
            .as_ref()
            .ok_or(SessionCommandError::Rpc(RpcFailure::Disposed))?;
        connection.send_prompt(message)?;
        self.prompt_in_flight = true;
        match mode {
            PromptSendMode::FreshTurn => self.turn_retry.start_prompt(message),
            PromptSendMode::RetryFailedTurn => self.turn_retry.start_retry(message),
        }
        Ok(())
    }

    /// Send a user prompt to the Session.
    ///
    /// Empty or whitespace-only messages are rejected before any spawn or wire
    /// traffic. The Session starts lazily if needed and enqueues `prompt`
    /// fire-and-forget; completion and normalized events flow through
    /// [`Session::next_event`] and [`Session::subscribe`].
    pub fn prompt(&mut self, message: &str) -> Result<(), SessionCommandError> {
        validate_message(message)?;
        self.send_turn_prompt(message, PromptSendMode::FreshTurn)
    }

    /// Explicitly retry the retained failed user turn.
    ///
    /// Requires a failed turn retained from a prior `turn_failed`; otherwise
    /// returns [`SessionCommandError::NoFailedTurnToRetry`] without spawning a
    /// child or sending a wire command. On success the exact retained user
    /// text is resent through the normal wire `prompt` command and the
    /// duplicate `user_message` OMP emits for the retry is suppressed one-shot
    /// so the append-only transcript keeps the original entry.
    pub fn retry_last_turn(&mut self) -> Result<(), SessionCommandError> {
        let text = self
            .turn_retry
            .failed_text
            .clone()
            .ok_or(SessionCommandError::NoFailedTurnToRetry)?;
        self.send_turn_prompt(&text, PromptSendMode::RetryFailedTurn)
    }

    /// Steer the active Session turn.
    ///
    /// Empty or whitespace-only messages are rejected first. The Session must
    /// already be started: before the first prompt or dispatch this returns
    /// [`SessionCommandError::NotStarted`] without spawning a child or sending
    /// wire traffic. When the verified OMP binary advertises native mid-turn
    /// steering this sends `steer`; otherwise it sends `follow_up` only and
    /// reports the queued message as undelivered. A `success: false` reply is
    /// reported as the command the child actually received. Queueing a
    /// follow-up emits a live-only `steering_updated` snapshot immediately,
    /// deduplicated against later identical normalized OMP `queue_update`
    /// snapshots.
    pub fn steer(&mut self, message: &str) -> Result<SteerOutcome, SessionCommandError> {
        validate_message(message)?;
        self.require_started()?;
        let native_steering = self.binary.capabilities.native_mid_turn_steering;
        if native_steering {
            self.send_checked_command(CommandKind::Steer, |connection| connection.steer(message))?;
            Ok(SteerOutcome::LiveSteered)
        } else {
            self.send_checked_command(CommandKind::FollowUp, |connection| {
                connection.follow_up(message)
            })?;
            let event = self.queue_follow_up_event();
            self.pending_outputs.push_back(PendingOutput::Event(event));
            Ok(SteerOutcome::QueuedFollowUp {
                undelivered: message.to_owned(),
            })
        }
    }

    /// Queue a follow-up message for the current turn.
    ///
    /// Empty or whitespace-only messages are rejected first. The Session must
    /// already be started: before the first prompt or dispatch this returns
    /// [`SessionCommandError::NotStarted`] without spawning a child or sending
    /// wire traffic. A live command checks the acknowledgement, refusing with
    /// [`SessionCommandError::CommandRefused`] when the child answers
    /// `success: false`. A queued follow-up emits a live-only
    /// `steering_updated` snapshot immediately.
    pub fn follow_up(&mut self, message: &str) -> Result<(), SessionCommandError> {
        validate_message(message)?;
        self.require_started()?;
        self.send_checked_command(CommandKind::FollowUp, |connection| {
            connection.follow_up(message)
        })?;
        let event = self.queue_follow_up_event();
        self.pending_outputs.push_back(PendingOutput::Event(event));
        Ok(())
    }

    /// Request a manual compaction with optional custom instructions.
    ///
    /// The Session must already be started: before the first prompt or
    /// dispatch this returns [`SessionCommandError::NotStarted`] without
    /// spawning a child or sending wire traffic. A live command checks the
    /// acknowledgement. Lifecycle `compacting`/`idle` status and
    /// `context_compacted` come from normalized `auto_compaction_*` events, not
    /// synthetic events.
    pub fn compact(
        &mut self,
        custom_instructions: Option<&str>,
    ) -> Result<(), SessionCommandError> {
        self.require_started()?;
        self.send_checked_command(CommandKind::Compact, |connection| {
            connection.compact(custom_instructions)
        })
    }

    /// Change the model within the Session's current provider.
    ///
    /// The target is validated with [`SessionModel::validate`]. A target
    /// provider different from the current provider returns
    /// [`SessionCommandError::ProviderChangeRequiresRespawn`] before spawning
    /// or sending any wire command because the provider key is fixed at child
    /// launch; the caller owns disposing and respawning the Session. Before
    /// the child starts, a same-provider change updates the stored and
    /// prepared model and overlay without spawning or sending a wire command,
    /// so the first prompt or dispatch launches with the new selection. Once
    /// started, same-provider changes require an idle Session with no prompt
    /// in flight, send `set_model`, and update both [`Session::model`] and the
    /// prepared launch state only after the child acknowledges success.
    pub fn set_model(
        &mut self,
        provider: Provider,
        model_id: &str,
    ) -> Result<(), SessionCommandError> {
        let target = SessionModel {
            provider,
            model_id: model_id.to_owned(),
            thinking_level: self.model.thinking_level,
        };
        target.validate().map_err(map_model_validation)?;
        if target.provider != self.model.provider {
            return Err(SessionCommandError::ProviderChangeRequiresRespawn {
                current: self.model.provider,
                requested: target.provider,
            });
        }
        self.require_idle()?;
        if self.connection.is_none() {
            return self.apply_model_target(target);
        }
        self.apply_live_model_change(target, true, false)
    }

    /// Change the thinking level within the Session's current provider and
    /// model.
    ///
    /// The target is validated with [`SessionModel::validate`]. Before the
    /// child starts, the change updates the stored and prepared selection
    /// without spawning or sending a wire command. Once started, the Session
    /// must be idle with no prompt in flight before any wire command is sent,
    /// and [`Session::model`] plus the prepared launch state update only after
    /// the child acknowledges success.
    pub fn set_thinking_level(&mut self, level: &str) -> Result<(), SessionCommandError> {
        let thinking_level =
            ThinkingLevel::parse(level).ok_or(SessionCommandError::InvalidThinkingLevel)?;
        let target = SessionModel {
            provider: self.model.provider,
            model_id: self.model.model_id.clone(),
            thinking_level,
        };
        target.validate().map_err(map_model_validation)?;
        self.require_idle()?;
        if self.connection.is_none() {
            return self.apply_model_target(target);
        }
        self.apply_live_model_change(target, false, true)
    }

    /// Apply a resolved model-role target to this Session (ADR 0005).
    ///
    /// The target is validated before any mutation. Identical targets return
    /// [`SessionTargetOutcome::Unchanged`] without requiring idle, spawning,
    /// wire traffic, or an event. Before the first spawn a changed target
    /// updates the prepared model, overlay, and stored model without spawning;
    /// a provider change applies without preflighting its key because the next
    /// spawn performs the key load and surfaces
    /// [`SessionCommandError::AuthMissing`] when absent.
    /// Once live, same-provider changes require an idle Session with no prompt
    /// in flight and use `set_model`/`set_thinking_level`, while a provider
    /// change preflights the new provider key, disposes and respawns the
    /// child, and resumes the native Session file through the ADR 0004 flow.
    /// Live success persists and queues one `model_changed` event.
    pub fn apply_role_target(
        &mut self,
        target: &SessionTarget,
    ) -> Result<SessionTargetOutcome, SessionCommandError> {
        let target_model = SessionModel {
            provider: target.provider,
            model_id: target.model_id.clone(),
            thinking_level: target.thinking_level,
        };
        target_model.validate().map_err(map_model_validation)?;
        let current = SessionTarget {
            provider: self.model.provider,
            model_id: self.model.model_id.clone(),
            thinking_level: self.model.thinking_level,
        };
        match plan_role_change(&current, target) {
            RoleChangePlan::NoChange => Ok(SessionTargetOutcome::Unchanged),
            RoleChangePlan::SetModel { .. }
            | RoleChangePlan::SetThinkingLevel { .. }
            | RoleChangePlan::SetModelAndThinking { .. } => {
                self.apply_same_provider_role_target(target_model)
            }
            RoleChangePlan::RespawnProvider { .. } => self.apply_provider_role_target(target_model),
        }
    }

    fn apply_same_provider_role_target(
        &mut self,
        target: SessionModel,
    ) -> Result<SessionTargetOutcome, SessionCommandError> {
        if self.connection.is_none() {
            self.apply_model_target(target)?;
            return Ok(SessionTargetOutcome::Applied);
        }
        self.require_idle()?;
        let send_model = self.model.model_id != target.model_id;
        let send_thinking = self.model.thinking_level != target.thinking_level;
        self.apply_live_model_change(target, send_model, send_thinking)?;
        Ok(SessionTargetOutcome::Applied)
    }

    fn apply_provider_role_target(
        &mut self,
        target: SessionModel,
    ) -> Result<SessionTargetOutcome, SessionCommandError> {
        if self.connection.is_none() {
            self.apply_model_target(target)?;
            return Ok(SessionTargetOutcome::Applied);
        }
        self.require_idle()?;
        self.preflight_provider_key(target.provider)?;
        let previous = self.model.clone();
        self.apply_model_target(target.clone())?;
        self.dispose_child_for_respawn();
        if let Err(error) = self.ensure_started() {
            let _ = self.apply_model_target(previous);
            return Err(error.into());
        }
        let event = model_changed_event(&target);
        if let Err(error) =
            append_transcript_events(self.prepared.paths(), std::slice::from_ref(&event))
        {
            let _ = self.apply_model_target(previous);
            self.dispose_child_for_respawn();
            return Err(error.into());
        }
        self.suppressed_model_echoes.clear();
        self.suppressed_model_echoes.push(target);
        self.pending_outputs.push_back(PendingOutput::Event(event));
        Ok(SessionTargetOutcome::Respawned)
    }

    fn preflight_provider_key(&mut self, provider: Provider) -> Result<(), SessionCommandError> {
        let account = provider_key_account(provider).ok_or(SessionCommandError::Launch(
            LaunchError::UnsupportedProvider(provider),
        ))?;
        let secret = self.keychain.load(account).map_err(|error| match error {
            KeychainError::NotFound | KeychainError::Unavailable => {
                SessionCommandError::AuthMissing { provider }
            }
            other => SessionCommandError::Launch(LaunchError::KeychainFailure {
                provider,
                error: other,
            }),
        })?;
        self.redactor.register_secret(secret.clone());
        self.normalizer.register_secret(secret.clone());
        self.host_tool_bridge.register_secret(secret);
        Ok(())
    }

    /// Dispose a live child for provider respawn without queueing or
    /// persisting a user-visible terminated/disposed transition, resetting
    /// transport-bound state for the replacement child while preserving
    /// already-pending outputs.
    fn dispose_child_for_respawn(&mut self) {
        self.prompt_in_flight = false;
        self.turn_retry.clear();
        self.host_tool_bridge
            .cancel_all(HostToolCancelReason::Disposed);
        if let Some(connection) = self.connection.take() {
            connection.dispose();
        }
        self.terminal = None;
        self.terminal_reported = false;
        self.last_steering = None;
        self.suppressed_model_echoes.clear();
        self.normalizer.mark_restarted();
    }

    fn apply_live_model_change(
        &mut self,
        target: SessionModel,
        send_model: bool,
        send_thinking: bool,
    ) -> Result<(), SessionCommandError> {
        let previous = self.model.clone();
        let mut model_applied = false;
        if send_model {
            self.send_checked_command(CommandKind::SetModel, |connection| {
                connection.set_model(target.provider_cli_id(), &target.model_id)
            })?;
            model_applied = true;
        }
        if send_thinking
            && let Err(error) = self
                .send_checked_command(CommandKind::SetThinkingLevel, |connection| {
                    connection.set_thinking_level(target.thinking_level.as_str())
                })
        {
            if model_applied {
                self.compensate_model_change(&target, &previous, true, false);
            }
            return Err(error);
        }
        if let Err(error) = self.apply_model_target(target.clone()) {
            self.compensate_model_change(&target, &previous, model_applied, send_thinking);
            return Err(error);
        }
        let event = model_changed_event(&target);
        if let Err(error) =
            append_transcript_events(self.prepared.paths(), std::slice::from_ref(&event))
        {
            let _ = self.apply_model_target(previous.clone());
            self.compensate_model_change(&target, &previous, model_applied, send_thinking);
            return Err(error.into());
        }
        self.suppressed_model_echoes.clear();
        self.suppressed_model_echoes.push(target);
        self.pending_outputs.push_back(PendingOutput::Event(event));
        Ok(())
    }

    fn compensate_model_change(
        &mut self,
        target: &SessionModel,
        previous: &SessionModel,
        restore_model: bool,
        restore_thinking: bool,
    ) {
        if restore_model {
            self.suppressed_model_echoes.clear();
            self.suppressed_model_echoes.push(target.clone());
        }
        if restore_thinking {
            let _ = self.send_checked_command(CommandKind::SetThinkingLevel, |connection| {
                connection.set_thinking_level(previous.thinking_level.as_str())
            });
        }
        if restore_model
            && self
                .send_checked_command(CommandKind::SetModel, |connection| {
                    connection.set_model(previous.provider_cli_id(), &previous.model_id)
                })
                .is_ok()
        {
            self.suppressed_model_echoes.push(previous.clone());
        }
    }

    fn require_idle(&self) -> Result<(), SessionCommandError> {
        let status = self.status();
        if status != SessionStatusState::Idle {
            return Err(SessionCommandError::NotIdle { status });
        }
        if self.prompt_in_flight {
            return Err(SessionCommandError::PromptInFlight);
        }
        Ok(())
    }

    fn require_started(&self) -> Result<(), SessionCommandError> {
        if self.connection.is_none() {
            return Err(SessionCommandError::NotStarted);
        }
        Ok(())
    }

    /// Send one control command over the live connection and map a
    /// `success: false` acknowledgement to [`SessionCommandError::CommandRefused`].
    fn send_checked_command<F>(
        &self,
        command: CommandKind,
        send: F,
    ) -> Result<(), SessionCommandError>
    where
        F: FnOnce(&RpcConnection) -> Result<Value, RpcFailure>,
    {
        let connection = self
            .connection
            .as_ref()
            .ok_or(SessionCommandError::Rpc(RpcFailure::Disposed))?;
        let result = send(connection)?;
        if !command_succeeded(&result) {
            return Err(SessionCommandError::CommandRefused { command });
        }
        Ok(())
    }

    /// Build the adapter-owned steering snapshot for one accepted follow-up.
    ///
    /// The counts are adapter-owned, not provider-reported fields: they start
    /// at zero and count accepted `follow_up` commands since the last
    /// authoritative OMP `queue_update`. Dedupe in [`Session::next_event`]
    /// suppresses only identical consecutive snapshots, never a changed count.
    fn queue_follow_up_event(&mut self) -> SessionEvent {
        let (queued_steering, queued_follow_up, live_steered) = match &self.last_steering {
            Some(last) => (
                last.queued_steering,
                last.queued_follow_up.saturating_add(1),
                last.live_steered,
            ),
            None => (0, 1, 0),
        };
        let snapshot = SessionSteeringUpdated {
            queued_steering,
            queued_follow_up,
            live_steered,
        };
        self.last_steering = Some(snapshot);
        SessionEvent::SteeringUpdated(snapshot)
    }

    fn apply_model_target(&mut self, target: SessionModel) -> Result<(), SessionCommandError> {
        self.prepared.update_model(target.clone())?;
        self.model = target;
        Ok(())
    }

    /// Cancel pending host tool calls for a turn abort and send `abort`.
    ///
    /// When the Session has not started this is a no-op. Pending host tool
    /// calls are dropped with [`HostToolCancelReason::TurnAbort`] before the
    /// connection's abort command is sent; no host tool result is sent for a
    /// dropped call. An accepted abort does not clear the in-flight prompt
    /// guard; the guard clears only when a drained lifecycle frame reports an
    /// idle or terminal state. Lifecycle status transitions remain driven by
    /// normalized events.
    pub fn abort(&mut self) -> Result<(), SessionCommandError> {
        if self.connection.is_none() {
            return Ok(());
        }
        self.host_tool_bridge
            .cancel_all(HostToolCancelReason::TurnAbort);
        self.send_checked_command(CommandKind::Abort, RpcConnection::abort)
    }

    /// Immediately dispose the child process tree, if any.
    pub fn dispose(&mut self) {
        self.prompt_in_flight = false;
        if self.connection.is_some() {
            self.host_tool_bridge
                .cancel_all(HostToolCancelReason::Disposed);
            if let Some(connection) = self.connection.take() {
                connection.dispose();
                self.handle_terminal(TerminalFailure::Rpc(RpcFailure::Disposed));
            }
        }
    }

    /// Gracefully dispose the child process tree, if any, and return the
    /// bounded teardown outcome.
    ///
    /// Pending host tool calls are cancelled with
    /// [`HostToolCancelReason::Disposed`], the child connection performs its
    /// bounded graceful teardown, and the Session queues exited status plus
    /// the terminal disposed error through the same path as [`Session::dispose`].
    /// Without a live child no teardown runs and the returned outcome reports
    /// no confirmed exit.
    pub fn dispose_gracefully(&mut self, options: DisposeOptions) -> DisposeOutcome {
        match self.take_live_connection_for_disposal() {
            Some(connection) => {
                let outcome = connection.dispose_gracefully(options);
                self.finish_detached_disposal();
                outcome
            }
            None => DisposeOutcome::nothing_to_dispose(),
        }
    }

    /// Detach the live connection for bounded graceful disposal by an external
    /// concurrency coordinator, preserving the Session terminal bookkeeping
    /// performed by [`Session::dispose_gracefully`] (ADR 0004).
    pub(crate) fn take_live_connection_for_disposal(&mut self) -> Option<RpcConnection> {
        self.prompt_in_flight = false;
        self.host_tool_bridge
            .cancel_all(HostToolCancelReason::Disposed);
        self.connection.take()
    }

    /// Complete a detached graceful disposal once the connection outcome is
    /// known, queueing the same exited status and disposed terminal error as
    /// [`Session::dispose_gracefully`].
    pub(crate) fn finish_detached_disposal(&mut self) {
        self.handle_terminal(TerminalFailure::Rpc(RpcFailure::Disposed));
    }

    fn handle_terminal(&mut self, failure: TerminalFailure) {
        let cancel_reason = match &failure {
            TerminalFailure::Rpc(RpcFailure::Disposed) => HostToolCancelReason::Disposed,
            _ => HostToolCancelReason::ChildExited,
        };
        self.prompt_in_flight = false;
        self.turn_retry.clear();
        self.host_tool_bridge.cancel_all(cancel_reason);
        if self.terminal.is_some() {
            return;
        }
        let mut events = self.normalizer.mark_exited();
        if let TerminalFailure::Rpc(RpcFailure::ProcessExited { code }) = &failure {
            events.push(SessionEvent::ProcessExited(SessionProcessExited {
                exit_code: *code,
            }));
        }
        let append_result = append_transcript_events(self.prepared.paths(), &events);
        self.pending_outputs
            .extend(events.into_iter().map(PendingOutput::Event));
        self.connection = None;
        match append_result {
            Ok(_) => self.terminal = Some(failure),
            Err(error) => {
                // Never discard a transcript append failure. It supersedes the
                // triggering terminal failure so the next_event caller
                // observes it, while the exited status remains queued.
                self.terminal = Some(TerminalFailure::Launch(error));
            }
        }
        self.terminal_reported = false;
    }
}

/// Rewrite `TurnFailed.message_id` values in one normalized batch so each
/// failure attributes to the latest persisted user message at its position in
/// the batch. The batch is persisted atomically before live queueing, so a
/// user message earlier in the same batch is already persisted when the
/// failure is attributed, while a later one is not yet part of that turn.
fn rewrite_turn_failed_message_ids(
    events: &mut [SessionEvent],
    prior_user_message_id: Option<&str>,
) {
    let mut latest_user_message_id = prior_user_message_id.map(str::to_owned);
    for event in events {
        match event {
            SessionEvent::UserMessage(payload) => {
                latest_user_message_id = Some(payload.message_id.clone());
            }
            SessionEvent::TurnFailed(payload) => {
                payload.message_id = latest_user_message_id.clone();
            }
            _ => {}
        }
    }
}

fn validate_message(message: &str) -> Result<(), SessionCommandError> {
    if message.trim().is_empty() {
        Err(SessionCommandError::InvalidMessage)
    } else {
        Ok(())
    }
}

fn command_succeeded(result: &Value) -> bool {
    result.get("success").and_then(Value::as_bool) == Some(true)
}

fn model_changed_event(target: &SessionModel) -> SessionEvent {
    SessionEvent::ModelChanged(SessionModelChanged {
        provider: target.provider,
        model_id: target.model_id.clone(),
        thinking_level: Some(target.thinking_level),
    })
}

fn map_model_validation(error: LaunchError) -> SessionCommandError {
    match error {
        LaunchError::InvalidModel => SessionCommandError::InvalidModel,
        LaunchError::InvalidThinkingLevel => SessionCommandError::InvalidThinkingLevel,
        other => SessionCommandError::Launch(other),
    }
}

enum NativeReservationCreate {
    AlreadyExists,
    Failed(LaunchError),
}

/// Reserve the deterministic next free `native-<n>.jsonl` path for a fresh
/// Session generation without spawning OMP or mutating the ledger.
///
/// The naming convention matches the OMP session-dir create-new convention:
/// the lowest unused index, skipping the previous generation's stored
/// reference even if its file is missing. Exclusive create makes concurrent
/// preparations pick distinct paths and fails closed if a non-regular entry
/// occupies a candidate.
fn reserve_planned_native_file(
    tessik_home: &Path,
    session_dir: &str,
    previous_native_session_file: &str,
    new_session_id: &str,
) -> Result<(String, NativeFileReservation), LaunchError> {
    let token = format!("{NATIVE_RESERVATION_PREFIX}{new_session_id}\n").into_bytes();
    let mut index: u64 = 1;
    loop {
        let filename = format!("native-{index}.jsonl");
        let stored_ref = format!("sessions/{session_dir}/omp/{filename}");
        if stored_ref != previous_native_session_file {
            let path = resolve_native_session_file(tessik_home, session_dir, &stored_ref)
                .map_err(LaunchError::NativeFileRef)?;
            match create_native_reservation(&path, &token) {
                Ok(()) => {
                    return Ok((stored_ref, NativeFileReservation { path, token }));
                }
                Err(NativeReservationCreate::AlreadyExists) => {}
                Err(NativeReservationCreate::Failed(error)) => return Err(error),
            }
        }
        index = index
            .checked_add(1)
            .ok_or_else(|| LaunchError::UnsafePath {
                path: tessik_home.join("sessions").join(session_dir).join("omp"),
                reason: "no available native session file name",
            })?;
    }
}

fn create_native_reservation(path: &Path, token: &[u8]) -> Result<(), NativeReservationCreate> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(NativeReservationCreate::AlreadyExists);
        }
        Err(error) => {
            return Err(NativeReservationCreate::Failed(LaunchError::Io {
                operation: "create native session file reservation",
                path: path.to_path_buf(),
                kind: error.kind(),
            }));
        }
    };
    if let Err(error) = file.write_all(token).and_then(|()| file.flush()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(NativeReservationCreate::Failed(LaunchError::Io {
            operation: "write native session file reservation",
            path: path.to_path_buf(),
            kind: error.kind(),
        }));
    }
    Ok(())
}

/// Snapshot of the native session directory before an uncommitted attempt so
/// fail-closed cleanup removes only newly created `.jsonl` files.
struct NativeDirSnapshot {
    dir: PathBuf,
    existing: HashSet<String>,
}

impl NativeDirSnapshot {
    fn capture(dir: &Path) -> Self {
        let mut existing = HashSet::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                existing.insert(entry.file_name().to_string_lossy().into_owned());
            }
        }
        Self {
            dir: dir.to_path_buf(),
            existing,
        }
    }

    fn contains(&self, path: &Path) -> bool {
        path.parent() == Some(self.dir.as_path())
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| self.existing.contains(name))
    }

    fn cleanup_new_jsonl_files(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if self.existing.contains(&name) || !name.ends_with(".jsonl") {
                continue;
            }
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                continue;
            }
            let _ = fs::remove_file(&path);
        }
    }
}

fn remove_uncommitted_native_file(path: &Path) -> Result<(), LaunchError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(LaunchError::UnsafePath {
                    path: path.to_path_buf(),
                    reason: "not a regular file",
                });
            }
            fs::remove_file(path).map_err(|error| LaunchError::Io {
                operation: "remove uncommitted native session file",
                path: path.to_path_buf(),
                kind: error.kind(),
            })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(LaunchError::Io {
            operation: "inspect uncommitted native session file",
            path: path.to_path_buf(),
            kind: error.kind(),
        }),
    }
}

fn validate_drone_id(drone_id: &str) -> Result<(), LaunchError> {
    if drone_id.is_empty() || drone_id.chars().any(char::is_control) {
        return Err(LaunchError::SessionLedger(
            SessionLedgerError::InvalidDroneId,
        ));
    }
    Ok(())
}

/// Map a failed resume attempt's launch or handshake error to the closed,
/// sanitized contract cause recorded on the `session_renewed` event.
///
/// Timestamps are acquired before any resume attempt starts, so
/// `LaunchError::Clock` cannot occur inside a resume attempt; it maps
/// defensively to [`SessionRenewedResumeFailure::LaunchIoFailed`]. Ledger
/// storage failures likewise map to `LaunchIoFailed` because the contract set
/// has no ledger-specific variant.
fn resume_failure_from_launch(error: LaunchError) -> SessionRenewedResumeFailure {
    use SessionRenewedResumeFailure as Cause;
    match error {
        LaunchError::InvalidSessionId
        | LaunchError::UnsupportedProvider(_)
        | LaunchError::InvalidModel
        | LaunchError::InvalidThinkingLevel
        | LaunchError::UnexpectedDroneCwd
        | LaunchError::MissingDroneCwd
        | LaunchError::InvalidPath { .. }
        | LaunchError::InvalidCwd { .. }
        | LaunchError::SessionRowClosed => Cause::LaunchConfigInvalid,
        LaunchError::UnsafePath { .. }
        | LaunchError::InsecureMode { .. }
        | LaunchError::TranscriptSerialization
        | LaunchError::OwnerOnlyUnsupported
        | LaunchError::Io { .. }
        | LaunchError::SessionLedger(_)
        | LaunchError::Clock(_) => Cause::LaunchIoFailed,
        LaunchError::InvalidDeliveryEnv { .. }
        | LaunchError::InvalidHostEnvironment { .. }
        | LaunchError::ForbiddenDeliveryEnv { .. } => Cause::LaunchEnvironmentInvalid,
        LaunchError::HookFailed => Cause::LaunchHookFailed,
        LaunchError::ForbiddenArgument | LaunchError::SecretInArguments => {
            Cause::LaunchArgumentsRejected
        }
        LaunchError::MissingProviderKey { .. } => Cause::ProviderKeyMissing,
        LaunchError::KeychainUnavailable { .. } => Cause::KeychainUnavailable,
        LaunchError::KeychainFailure { .. } => Cause::KeychainFailure,
        LaunchError::Rpc(failure) => resume_failure_from_rpc(failure),
        LaunchError::ResumeStamp(_) => Cause::ResumeStampInvalid,
        LaunchError::NativeFileRef(error) => resume_failure_from_native_ref(error),
        LaunchError::NativeFileNotRenewed => Cause::ReportedFileMismatch,
        LaunchError::PreparedSessionMismatch => Cause::LaunchConfigInvalid,
    }
}

fn resume_failure_from_rpc(failure: RpcFailure) -> SessionRenewedResumeFailure {
    use SessionRenewedResumeFailure as Cause;
    match failure {
        RpcFailure::Framing(_) => Cause::RpcFraming,
        RpcFailure::QueueOverflow { .. } => Cause::RpcQueueOverflow,
        RpcFailure::CommandTimeout { .. } => Cause::RpcCommandTimeout,
        RpcFailure::ProcessExited { .. } => Cause::RpcProcessExited,
        RpcFailure::Io { .. } => Cause::RpcIo,
        RpcFailure::Disposed => Cause::RpcDisposed,
        RpcFailure::CapabilityMismatch { detail } => match detail {
            CapabilityMismatchDetail::InvalidSurface {
                reason: InvalidSurfaceReason::SessionFileNotNonEmptyString,
            } => Cause::ReportedFileInvalid,
            CapabilityMismatchDetail::InvalidSurface { .. }
            | CapabilityMismatchDetail::MissingTool { .. }
            | CapabilityMismatchDetail::UnexpectedBuiltin { .. }
            | CapabilityMismatchDetail::DuplicateTool { .. }
            | CapabilityMismatchDetail::ToolNamesMismatch { .. }
            | CapabilityMismatchDetail::SchemaHashMismatch { .. }
            | CapabilityMismatchDetail::InvalidToolDefinition { .. } => {
                Cause::RpcCapabilityMismatch
            }
        },
        RpcFailure::Protocol { .. } => Cause::RpcProtocol,
        RpcFailure::HandshakeTimeout { .. } => Cause::RpcHandshakeTimeout,
    }
}

fn resume_failure_from_native_ref(error: NativeFileRefError) -> SessionRenewedResumeFailure {
    use NativeFileRefError as Ref;
    use SessionRenewedResumeFailure as Cause;
    match error {
        Ref::InvalidSessionDir | Ref::InvalidStoredRef => Cause::StoredFileRefInvalid,
        Ref::InvalidReportedPath => Cause::ReportedFileInvalid,
        Ref::Symlink => Cause::ReportedFileSymlink,
    }
}

fn validate_host_tools(host_tools: &[Value]) -> Result<Vec<String>, RpcFailure> {
    let mut names = Vec::with_capacity(host_tools.len());
    let mut seen = HashSet::new();
    for definition in host_tools {
        let Some(object) = definition.as_object() else {
            return Err(invalid_definition(InvalidToolDefinitionReason::NotObject));
        };
        let name = match object.get("name") {
            Some(Value::String(name)) if name.is_empty() => {
                return Err(invalid_definition(InvalidToolDefinitionReason::EmptyName));
            }
            Some(Value::String(name)) => name,
            Some(_) => {
                return Err(invalid_definition(
                    InvalidToolDefinitionReason::NameNotString,
                ));
            }
            None => {
                return Err(invalid_definition(InvalidToolDefinitionReason::MissingName));
            }
        };
        if !seen.insert(name.to_string()) {
            return Err(invalid_definition(
                InvalidToolDefinitionReason::DuplicateName {
                    name: name.to_string(),
                },
            ));
        }
        match object.get("description") {
            Some(Value::String(_)) => {}
            Some(_) => {
                return Err(invalid_definition(
                    InvalidToolDefinitionReason::DescriptionNotString,
                ));
            }
            None => {
                return Err(invalid_definition(
                    InvalidToolDefinitionReason::MissingDescription,
                ));
            }
        }
        match object.get("parameters") {
            Some(Value::Object(_)) => {}
            Some(_) => {
                return Err(invalid_definition(
                    InvalidToolDefinitionReason::ParametersNotObject,
                ));
            }
            None => {
                return Err(invalid_definition(
                    InvalidToolDefinitionReason::MissingParameters,
                ));
            }
        }
        names.push(name.to_string());
    }
    Ok(names)
}

fn invalid_definition(reason: InvalidToolDefinitionReason) -> RpcFailure {
    RpcFailure::CapabilityMismatch {
        detail: CapabilityMismatchDetail::InvalidToolDefinition { reason },
    }
}

fn invalid_surface(reason: InvalidSurfaceReason) -> RpcFailure {
    RpcFailure::CapabilityMismatch {
        detail: CapabilityMismatchDetail::InvalidSurface { reason },
    }
}

fn map_control_failure(failure: RpcFailure, stage: HandshakeStage) -> RpcFailure {
    match failure {
        RpcFailure::CommandTimeout { timeout, .. } => {
            RpcFailure::HandshakeTimeout { stage, timeout }
        }
        other => other,
    }
}

/// Validated non-empty `sessionFile` path reported by OMP `get_state`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReportedSessionFile(String);

impl ReportedSessionFile {
    fn parse(state_result: &Value) -> Result<Self, RpcFailure> {
        state_result
            .get("sessionFile")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(|value| Self(value.to_owned()))
            .ok_or_else(|| invalid_surface(InvalidSurfaceReason::SessionFileNotNonEmptyString))
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

struct StartedSession {
    connection: RpcConnection,
    reported_session_file: ReportedSessionFile,
}

struct NormalizedStart {
    connection: RpcConnection,
    native_session_file: String,
}

impl StartedSession {
    fn normalize(
        self,
        tessik_home: &Path,
        session_dir: &str,
    ) -> Result<NormalizedStart, LaunchError> {
        match stored_native_file_ref(
            tessik_home,
            session_dir,
            self.reported_session_file.as_str(),
        ) {
            Ok(native_session_file) => Ok(NormalizedStart {
                connection: self.connection,
                native_session_file,
            }),
            Err(error) => {
                self.connection.dispose();
                Err(LaunchError::NativeFileRef(error))
            }
        }
    }
}

struct OpenHandshake {
    reported_session_file: ReportedSessionFile,
}

fn perform_open_handshake(
    connection: &RpcConnection,
    profile: SessionProfile,
    host_tools: &[Value],
    host_tool_names: &[String],
    limits: &RpcLimits,
) -> Result<OpenHandshake, RpcFailure> {
    let ready = wait_for_ready(connection, limits.ready_timeout)?;
    verify_ready(&ready)?;
    verify_negotiation(connection)?;
    let StateSuccess {
        state,
        reported_session_file,
    } = get_state_success(connection)?;
    let surface = parse_dump_tools(&state)?;
    verify_builtin_surface(&surface, profile, &[])?;
    install_and_verify_host_tools(connection, profile, host_tools, host_tool_names)?;
    Ok(OpenHandshake {
        reported_session_file,
    })
}

fn wait_for_ready(connection: &RpcConnection, timeout: Duration) -> Result<Value, RpcFailure> {
    let deadline = Instant::now().checked_add(timeout);
    loop {
        let remaining = match deadline {
            Some(deadline) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(RpcFailure::HandshakeTimeout {
                        stage: HandshakeStage::Ready,
                        timeout,
                    });
                }
                deadline.saturating_duration_since(now)
            }
            None => timeout,
        };
        match connection.recv_frame_timeout(remaining) {
            Ok(Some(frame)) => {
                if frame.get("type").and_then(Value::as_str) == Some(READY_FRAME_TYPE) {
                    return Ok(frame);
                }
                // Ignore unrelated frames that arrive before ready; the ready
                // frame must still arrive within the bounded wait.
            }
            Ok(None) => {
                return Err(RpcFailure::HandshakeTimeout {
                    stage: HandshakeStage::Ready,
                    timeout,
                });
            }
            Err(failure) => return Err(failure),
        }
    }
}

fn verify_ready(ready: &Value) -> Result<(), RpcFailure> {
    let protocol_version = ready
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok());
    if protocol_version != Some(READY_PROTOCOL_VERSION) {
        return Err(RpcFailure::Protocol {
            failure: ProtocolFailure::ReadyProtocolVersion {
                expected: READY_PROTOCOL_VERSION,
                actual: protocol_version,
            },
        });
    }
    let supports_v2 = ready
        .get("supportedProtocolVersions")
        .and_then(Value::as_array)
        .is_some_and(|versions| {
            versions
                .iter()
                .any(|version| version.as_u64() == Some(u64::from(NEGOTIATED_PROTOCOL_VERSION)))
        });
    if !supports_v2 {
        return Err(RpcFailure::Protocol {
            failure: ProtocolFailure::ReadySupportedVersions {
                required: NEGOTIATED_PROTOCOL_VERSION,
            },
        });
    }
    Ok(())
}

fn verify_negotiation(connection: &RpcConnection) -> Result<(), RpcFailure> {
    let result = connection
        .negotiate_protocol()
        .map_err(|failure| map_control_failure(failure, HandshakeStage::NegotiateProtocol))?;
    if result.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(RpcFailure::Protocol {
            failure: ProtocolFailure::NegotiationRefused,
        });
    }
    Ok(())
}

struct StateSuccess {
    state: Value,
    reported_session_file: ReportedSessionFile,
}

/// Extract the command payload from either a real OMP generic response
/// envelope (`{type:"response", command, success, data:{...}}`) or the
/// flattened stand-in result frame (`{type:"..._result", success, ...}`).
pub(crate) fn response_payload(frame: &Value) -> &Value {
    frame
        .get("data")
        .filter(|value| value.is_object())
        .unwrap_or(frame)
}

fn get_state_payload(connection: &RpcConnection) -> Result<Value, RpcFailure> {
    let result = connection
        .get_state()
        .map_err(|failure| map_control_failure(failure, HandshakeStage::GetState))?;
    if result.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(RpcFailure::Protocol {
            failure: ProtocolFailure::ControlRefused {
                command: GET_STATE_FRAME_TYPE,
            },
        });
    }
    Ok(response_payload(&result).clone())
}

fn get_state_success(connection: &RpcConnection) -> Result<StateSuccess, RpcFailure> {
    let state = get_state_payload(connection)?;
    let reported_session_file = ReportedSessionFile::parse(&state)?;
    Ok(StateSuccess {
        state,
        reported_session_file,
    })
}

/// Whether the open handshake requires OMP `get_state` to report a native
/// `sessionFile` (Session open) or accepts its absence (capability probe).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionFilePolicy {
    Required,
    Optional,
}

fn install_and_verify_host_tools(
    connection: &RpcConnection,
    profile: SessionProfile,
    host_tools: &[Value],
    expected_names: &[String],
) -> Result<(), RpcFailure> {
    install_and_verify_host_tools_with_session_file(
        connection,
        profile,
        host_tools,
        expected_names,
        SessionFilePolicy::Required,
    )
}

fn install_and_verify_host_tools_with_session_file(
    connection: &RpcConnection,
    profile: SessionProfile,
    host_tools: &[Value],
    expected_names: &[String],
    session_file: SessionFilePolicy,
) -> Result<(), RpcFailure> {
    let result = connection
        .set_host_tools(host_tools.to_vec())
        .map_err(|failure| map_control_failure(failure, HandshakeStage::SetHostTools))?;
    if result.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(RpcFailure::Protocol {
            failure: ProtocolFailure::ControlRefused {
                command: SET_HOST_TOOLS_FRAME_TYPE,
            },
        });
    }
    let actual_names = parse_tool_names(&result, expected_names)?;
    if actual_names.as_slice() != expected_names {
        return Err(RpcFailure::CapabilityMismatch {
            detail: CapabilityMismatchDetail::ToolNamesMismatch {
                expected: expected_names.to_vec(),
                actual: actual_names,
            },
        });
    }
    let state = match session_file {
        SessionFilePolicy::Required => get_state_success(connection)?.state,
        SessionFilePolicy::Optional => get_state_payload(connection)?,
    };
    let surface = parse_dump_tools(&state)?;
    verify_builtin_surface(&surface, profile, expected_names)?;
    verify_host_tool_schemas(&surface, host_tools, expected_names)?;
    Ok(())
}

/// Run the shared mandatory RPC v2 handshake for the startup capability probe.
///
/// Verifies `ready`, v2 negotiation, the empty built-in surface under
/// `--no-tools`, `set_host_tools` with one probe host tool, exact `toolNames`
/// acknowledgement, and the second `get_state` `dumpTools` visibility and
/// canonical schema hash. Unlike a Session open, the probe accepts a
/// `get_state` response without `sessionFile` because it never persists or
/// resumes a native Session file.
pub(crate) fn perform_probe_handshake(
    connection: &RpcConnection,
    limits: &RpcLimits,
    host_tool: &Value,
) -> Result<(), RpcFailure> {
    let ready = wait_for_ready(connection, limits.ready_timeout)?;
    verify_ready(&ready)?;
    verify_negotiation(connection)?;
    let state = get_state_payload(connection)?;
    let surface = parse_dump_tools(&state)?;
    let profile = SessionProfile::mind();
    verify_builtin_surface(&surface, profile, &[])?;
    let host_tools = [host_tool.clone()];
    let expected_names = validate_host_tools(&host_tools)?;
    install_and_verify_host_tools_with_session_file(
        connection,
        profile,
        &host_tools,
        &expected_names,
        SessionFilePolicy::Optional,
    )
}

fn parse_tool_names(result: &Value, expected: &[String]) -> Result<Vec<String>, RpcFailure> {
    let payload = response_payload(result);
    let Some(value) = payload.get("toolNames") else {
        return Err(RpcFailure::CapabilityMismatch {
            detail: CapabilityMismatchDetail::ToolNamesMismatch {
                expected: expected.to_vec(),
                actual: Vec::new(),
            },
        });
    };
    let array = value
        .as_array()
        .ok_or_else(|| invalid_surface(InvalidSurfaceReason::ToolNamesNotArray))?;
    let mut names = Vec::with_capacity(array.len());
    for item in array {
        let name = item
            .as_str()
            .ok_or_else(|| invalid_surface(InvalidSurfaceReason::ToolNamesEntryNotString))?;
        names.push(name.to_string());
    }
    Ok(names)
}

struct DumpTool {
    name: String,
    schema_hash: Option<String>,
    parameters: Option<Value>,
}

fn parse_dump_tools(state_result: &Value) -> Result<Vec<DumpTool>, RpcFailure> {
    let tools = state_result
        .get("dumpTools")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_surface(InvalidSurfaceReason::DumpToolsNotArray))?;
    let mut parsed = Vec::with_capacity(tools.len());
    let mut seen_names = HashSet::new();
    for entry in tools {
        let object = entry
            .as_object()
            .ok_or_else(|| invalid_surface(InvalidSurfaceReason::DumpToolsEntryNotObject))?;
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| invalid_surface(InvalidSurfaceReason::DumpToolsMissingName))?;
        if !seen_names.insert(name.to_string()) {
            return Err(RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::DuplicateTool {
                    name: name.to_string(),
                },
            });
        }
        let schema_hash = match object.get("schemaHash") {
            None => None,
            Some(Value::String(hash)) => Some(hash.clone()),
            Some(_) => {
                return Err(invalid_surface(
                    InvalidSurfaceReason::DumpToolsSchemaHashNotString,
                ));
            }
        };
        parsed.push(DumpTool {
            name: name.to_string(),
            schema_hash,
            parameters: object.get("parameters").cloned(),
        });
    }
    Ok(parsed)
}

fn verify_builtin_surface(
    surface: &[DumpTool],
    profile: SessionProfile,
    allowed_extra: &[String],
) -> Result<(), RpcFailure> {
    let expected = profile.builtin_tools();
    let actual_names: Vec<&str> = surface.iter().map(|tool| tool.name.as_str()).collect();
    let actual_set: HashSet<&str> = actual_names.iter().copied().collect();
    for builtin in expected {
        if !actual_set.contains(*builtin) {
            return Err(RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::MissingTool {
                    name: (*builtin).to_string(),
                },
            });
        }
    }
    let allowed: HashSet<&str> = allowed_extra.iter().map(String::as_str).collect();
    for actual in &actual_names {
        if !expected.contains(actual) && !allowed.contains(actual) {
            return Err(RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::UnexpectedBuiltin {
                    name: (*actual).to_string(),
                },
            });
        }
    }
    Ok(())
}

fn verify_host_tool_schemas(
    surface: &[DumpTool],
    host_tools: &[Value],
    names: &[String],
) -> Result<(), RpcFailure> {
    for (definition, name) in host_tools.iter().zip(names.iter()) {
        let entry = surface
            .iter()
            .find(|tool| &tool.name == name)
            .ok_or_else(|| RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::MissingTool { name: name.clone() },
            })?;
        let expected = canonical_schema_hash(definition);
        let schema_mismatch = |actual: Option<String>| RpcFailure::CapabilityMismatch {
            detail: CapabilityMismatchDetail::SchemaHashMismatch {
                tool: name.clone(),
                expected: expected.clone(),
                actual,
            },
        };
        match &entry.schema_hash {
            Some(actual) => {
                if actual != &expected {
                    return Err(schema_mismatch(Some(actual.clone())));
                }
            }
            None => {
                let Some(Value::Object(_)) = &entry.parameters else {
                    return Err(schema_mismatch(None));
                };
                let reported = canonical_schema_hash(
                    &serde_json::json!({"parameters": entry.parameters.clone()}),
                );
                if reported != expected {
                    return Err(schema_mismatch(Some(reported)));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tessik_contract::SessionEvent;

    use super::rewrite_turn_failed_message_ids;

    fn event(value: Value) -> SessionEvent {
        serde_json::from_value(value).expect("valid SessionEvent literal")
    }

    fn user_message(message_id: &str) -> SessionEvent {
        event(json!({
            "type": "user_message",
            "content": {
                "messageId": message_id,
                "text": "prompt",
                "steering": false,
            },
        }))
    }

    fn turn_failed(message_id: Option<&str>) -> SessionEvent {
        let mut content = json!({
            "stopReason": "error",
            "errorStatus": 429,
        });
        if let Some(message_id) = message_id {
            content["messageId"] = json!(message_id);
        }
        event(json!({"type": "turn_failed", "content": content}))
    }

    fn failed_message_id(event: &SessionEvent) -> Option<&str> {
        match event {
            SessionEvent::TurnFailed(payload) => payload.message_id.as_deref(),
            other => panic!("expected turn_failed, got {other:?}"),
        }
    }

    #[test]
    fn same_batch_user_message_attributes_preceding_turn_failed() {
        let mut events = vec![
            user_message("msg-persisted"),
            turn_failed(Some("msg-wire-failed")),
        ];

        rewrite_turn_failed_message_ids(&mut events, Some("msg-prior"));

        assert_eq!(failed_message_id(&events[1]), Some("msg-persisted"));
    }

    #[test]
    fn same_batch_turn_failed_ignores_later_user_message() {
        let mut events = vec![
            turn_failed(Some("msg-wire-failed")),
            user_message("msg-persisted-later"),
        ];

        rewrite_turn_failed_message_ids(&mut events, Some("msg-prior"));

        assert_eq!(failed_message_id(&events[0]), Some("msg-prior"));
    }

    #[test]
    fn same_batch_user_message_without_prior_attributes_earlier_failure_to_none() {
        let mut events = vec![
            turn_failed(Some("msg-wire-failed")),
            user_message("msg-persisted-later"),
        ];

        rewrite_turn_failed_message_ids(&mut events, None);

        assert_eq!(failed_message_id(&events[0]), None);
    }
}
