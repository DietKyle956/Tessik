//! Normalized Session wire events shared by live streams and the app-owned
//! transcript (ADR 0004).
//!
//! Raw OMP frame types never appear in this contract. Every event carries one
//! normalized payload in the adjacent `{type, content}` envelope; payload
//! fields are camelCase, variant tags are snake_case, and absent optional
//! values stay absent rather than being defaulted to zero.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use typeshare::{U53, typeshare};

use crate::{EntityId, EventActor, EventRefs, Sequence, ThinkingLevel, Timestamp};

/// Maximum byte length of `argumentsJson` before it is replaced with a typed
/// [`SessionTruncationMarker`] (256 KiB, ADR 0004).
pub const SESSION_ARGUMENTS_JSON_MAX_BYTES: usize = 262_144;

/// Maximum byte length of `resultJson` before it is replaced with a typed
/// [`SessionTruncationMarker`] (256 KiB, ADR 0004).
pub const SESSION_RESULT_JSON_MAX_BYTES: usize = 262_144;

/// Maximum byte length of `errorMessage` (4 KiB, ADR 0004).
pub const SESSION_ERROR_MESSAGE_MAX_BYTES: usize = 4_096;

/// Closed Drone host tool set (ADR 0008).
///
/// Task writes, settlement, links, dispatch, steering, `finish_drone`,
/// `cancel_drone`, settings, transcript reads, and other-Task tools are
/// deliberately absent: Drone authority is closed to its own Task.
pub const DRONE_HOST_TOOL_NAMES: &[&str] = &[
    "read_guidance",
    "emit_card",
    "revise_card",
    "withdraw_card",
    "reply_to_card",
    "submit_report",
];

/// Provider that can serve a Session model or Sub-Mind request (ADR 0005).
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    /// DeepSeek API provider.
    #[serde(rename = "deepseek")]
    Deepseek,
    /// z.AI API provider.
    #[serde(rename = "zai")]
    Zai,
    /// Optional local System One/JEV provider for Sub-Mind calls.
    #[serde(rename = "local_jev")]
    LocalJev,
}

impl Provider {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deepseek => "deepseek",
            Self::Zai => "zai",
            Self::LocalJev => "local_jev",
        }
    }

    /// Parse a canonical wire label, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "deepseek" => Some(Self::Deepseek),
            "zai" => Some(Self::Zai),
            "local_jev" => Some(Self::LocalJev),
            _ => None,
        }
    }

    /// Whether this provider serves the chat model roles.
    pub const fn is_chat(self) -> bool {
        matches!(self, Self::Deepseek | Self::Zai)
    }
}

impl FromStr for Provider {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown provider: {value}"))
    }
}

/// Origin of a tool call recorded in a normalized Session event.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOrigin {
    /// Built-in tool shipped by the pinned OMP runtime.
    #[serde(rename = "built_in")]
    BuiltIn,
    /// Host tool dispatched through the Rust `HostToolHandler` gate.
    #[serde(rename = "host")]
    Host,
}

/// Severity of a user-visible Session notice.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    /// Informational notice.
    #[serde(rename = "info")]
    Info,
    /// Warning that does not fail the Session.
    #[serde(rename = "warning")]
    Warning,
    /// Error notice.
    #[serde(rename = "error")]
    Error,
}

/// Live Session status states reported over ephemeral streams.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatusState {
    /// No turn is running.
    #[serde(rename = "idle")]
    Idle,
    /// A turn is running.
    #[serde(rename = "busy")]
    Busy,
    /// OMP compaction is running.
    #[serde(rename = "compacting")]
    Compacting,
    /// The Session child exited.
    #[serde(rename = "exited")]
    Exited,
}

/// Kind of Session profile: orchestrator Mind or Task Drone.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// Orchestrator Mind Session.
    Mind,
    /// Task Drone Session.
    Drone,
}

impl SessionKind {
    /// Canonical lowercase wire/stamp label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mind => "mind",
            Self::Drone => "drone",
        }
    }
}

/// Why a Session was renewed under a new session id (ADR 0004).
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionRenewedReason {
    /// The Session prompt changed.
    PromptChanged,
    /// The Session tool set changed.
    ToolsChanged,
    /// The Session worktree changed.
    WorktreeChanged,
    /// The persisted Session file was missing.
    FileMissing,
    /// The persisted Session file was corrupt.
    FileCorrupt,
    /// The Citizen started a new conversation after a residual context
    /// overflow (ADR 0005).
    ContextOverflow,
}

impl SessionRenewedReason {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PromptChanged => "prompt_changed",
            Self::ToolsChanged => "tools_changed",
            Self::WorktreeChanged => "worktree_changed",
            Self::FileMissing => "file_missing",
            Self::FileCorrupt => "file_corrupt",
            Self::ContextOverflow => "context_overflow",
        }
    }
}

/// Typed, sanitized cause of a failed resume attempt that triggered a fresh
/// Session launch.
///
/// The closed [`SessionRenewedReason`] set stays unchanged; this enum supplies
/// the finer resume failure cause recorded alongside it in
/// [`SessionRenewedPayload::resume_failure`]. Variants carry no paths,
/// messages, payloads, or other diagnostics.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionRenewedResumeFailure {
    /// OMP reported a session file that resolves to a different file than the
    /// stored native session file reference.
    ReportedFileMismatch,
    /// OMP reported a session file path that failed validation.
    ReportedFileInvalid,
    /// OMP reported a session file path that resolves through a symlink.
    ReportedFileSymlink,
    /// The stored native session file reference or session directory failed
    /// validation.
    StoredFileRefInvalid,
    /// The selected provider key was missing.
    ProviderKeyMissing,
    /// The OS keychain was unavailable.
    KeychainUnavailable,
    /// The OS keychain returned another failure.
    KeychainFailure,
    /// The prepared Session model or launch configuration failed validation.
    LaunchConfigInvalid,
    /// The child launch environment failed validation.
    LaunchEnvironmentInvalid,
    /// The extra-extension hook failed.
    LaunchHookFailed,
    /// Extra launch arguments were rejected.
    LaunchArgumentsRejected,
    /// A filesystem operation during launch failed.
    LaunchIoFailed,
    /// Computing or validating the resume stamp failed.
    ResumeStampInvalid,
    /// RPC framing failed.
    RpcFraming,
    /// A bounded RPC queue overflowed.
    RpcQueueOverflow,
    /// An RPC control command timed out.
    RpcCommandTimeout,
    /// The child process exited before the resume completed.
    RpcProcessExited,
    /// An RPC I/O operation failed.
    RpcIo,
    /// The RPC connection was disposed.
    RpcDisposed,
    /// The RPC handshake reported a capability mismatch.
    RpcCapabilityMismatch,
    /// The RPC protocol handshake failed.
    RpcProtocol,
    /// The RPC open handshake timed out.
    RpcHandshakeTimeout,
}

impl SessionRenewedResumeFailure {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReportedFileMismatch => "reported_file_mismatch",
            Self::ReportedFileInvalid => "reported_file_invalid",
            Self::ReportedFileSymlink => "reported_file_symlink",
            Self::StoredFileRefInvalid => "stored_file_ref_invalid",
            Self::ProviderKeyMissing => "provider_key_missing",
            Self::KeychainUnavailable => "keychain_unavailable",
            Self::KeychainFailure => "keychain_failure",
            Self::LaunchConfigInvalid => "launch_config_invalid",
            Self::LaunchEnvironmentInvalid => "launch_environment_invalid",
            Self::LaunchHookFailed => "launch_hook_failed",
            Self::LaunchArgumentsRejected => "launch_arguments_rejected",
            Self::LaunchIoFailed => "launch_io_failed",
            Self::ResumeStampInvalid => "resume_stamp_invalid",
            Self::RpcFraming => "rpc_framing",
            Self::RpcQueueOverflow => "rpc_queue_overflow",
            Self::RpcCommandTimeout => "rpc_command_timeout",
            Self::RpcProcessExited => "rpc_process_exited",
            Self::RpcIo => "rpc_io",
            Self::RpcDisposed => "rpc_disposed",
            Self::RpcCapabilityMismatch => "rpc_capability_mismatch",
            Self::RpcProtocol => "rpc_protocol",
            Self::RpcHandshakeTimeout => "rpc_handshake_timeout",
        }
    }
}

/// Compact durable facts for a renewed Session.
///
/// Prompts, paths, and transcripts never travel in the event payload. `reason`
/// stays within the closed [`SessionRenewedReason`] set;
/// `resumeFailure` records why a failed resume attempt was retried as a fresh
/// Session and is omitted when renewal was not caused by a failed resume.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRenewedPayload {
    /// Session id that was replaced.
    pub previous_session_id: EntityId,
    /// New Session id.
    pub session_id: EntityId,
    /// Reason the Session was renewed.
    pub reason: SessionRenewedReason,
    /// Typed cause of a failed resume attempt, omitted when renewal was not
    /// caused by a failed resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_failure: Option<SessionRenewedResumeFailure>,
}

/// Durable `session_renewed` domain event envelope.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRenewedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: SessionRenewedPayload,
}

/// Wire event type string for the durable `session_renewed` event.
pub const EVENT_SESSION_RENEWED: &str = "session_renewed";

/// Normalized Session event union used for both live streams and persisted
/// transcript entries (ADR 0004).
///
/// Adjacently tagged as `{type, content}` with snake_case tags and camelCase
/// payload fields. Unknown tags are rejected; unknown JSON fields inside a
/// recognized variant are ignored per ADR 0003.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum SessionEvent {
    /// Citizen or Mind message delivered to the Session.
    UserMessage(SessionUserMessage),
    /// Completed assistant message with ordered text and thinking blocks.
    AssistantMessage(SessionAssistantMessage),
    /// Tool call started; over-cap arguments carry a truncation marker.
    ToolCallStarted(SessionToolCallStarted),
    /// Tool call finished; over-cap results carry a truncation marker.
    ToolCallFinished(SessionToolCallFinished),
    /// Failed turn with raw typed adapter failure fields.
    TurnFailed(SessionTurnFailed),
    /// Context compaction result and optional token counts.
    ContextCompacted(SessionContextCompacted),
    /// Persisted model switch for the Session.
    ModelChanged(SessionModelChanged),
    /// Informational or error notice for the Session.
    Notice(SessionNotice),
    /// Live-only assistant text delta.
    AssistantDelta(SessionDelta),
    /// Live-only thinking delta.
    ThinkingDelta(SessionDelta),
    /// Live-only steering queue counters.
    SteeringUpdated(SessionSteeringUpdated),
    /// Live-only Session status transition.
    SessionStatus(SessionStatusPayload),
    /// First live payload after subscribing to a Session stream.
    SessionSnapshot(SessionSnapshotPayload),
    /// Live-only child process exit notification.
    ProcessExited(SessionProcessExited),
}

/// Persisted `user_message` payload.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUserMessage {
    /// Stable normalized transcript message id.
    pub message_id: EntityId,
    /// Message text.
    pub text: String,
    /// Whether this message steered an already-busy turn.
    pub steering: bool,
}

/// Persisted `assistant_message` payload.
///
/// `stopReason` is the raw normalized adapter string; prose is never parsed or
/// classified from it. Usage is omitted when OMP reported none.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionAssistantMessage {
    /// Stable normalized transcript message id.
    pub message_id: EntityId,
    /// Ordered text and thinking blocks in the message.
    pub blocks: Vec<AssistantBlock>,
    /// Raw normalized stop reason from the adapter; never classified from prose.
    pub stop_reason: String,
    /// Usage reported for this message, omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<SessionUsage>,
}

/// One ordered block inside an assistant message.
///
/// Adjacently tagged as `{type, content}` with snake_case tags `text` and
/// `thinking`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum AssistantBlock {
    /// Text content block.
    Text(SessionTextBlock),
    /// Thinking content block.
    Thinking(SessionThinkingBlock),
}

/// Payload of an assistant `text` block.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTextBlock {
    /// Text content.
    pub text: String,
}

/// Payload of an assistant `thinking` block.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionThinkingBlock {
    /// Thinking content.
    pub thinking: String,
}

/// Usage reported for one assistant message (ADR 0004, 0005).
///
/// Required token counts are always present. Optional reasoning/context
/// tokens and cost fields are omitted when absent and never defaulted to
/// zero; a measured zero stays zero.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsage {
    /// Input tokens consumed by the request.
    pub input_tokens: U53,
    /// Output tokens produced by the model.
    pub output_tokens: U53,
    /// Tokens read from the provider prompt cache.
    pub cache_read_tokens: U53,
    /// Tokens written to the provider prompt cache.
    pub cache_write_tokens: U53,
    /// Total tokens reported by the provider.
    pub total_tokens: U53,
    /// Reasoning tokens when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<U53>,
    /// Context window tokens when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<U53>,
    /// Input cost in USD when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_input_usd: Option<f64>,
    /// Output cost in USD when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_output_usd: Option<f64>,
    /// Cache-read cost in USD when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_cache_read_usd: Option<f64>,
    /// Cache-write cost in USD when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_cache_write_usd: Option<f64>,
    /// Total cost in USD when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_total_usd: Option<f64>,
}

/// Persisted `tool_call_started` payload.
///
/// `argumentsJson` is a JSON string capped at
/// [`SESSION_ARGUMENTS_JSON_MAX_BYTES`]. Over-cap arguments are replaced with
/// the typed [`SessionTruncationMarker`] JSON object; this variant has no
/// separate `truncated` flag because the marker itself signals truncation.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionToolCallStarted {
    /// Stable tool call id.
    pub tool_call_id: EntityId,
    /// Tool name.
    pub tool_name: String,
    /// Tool arguments as JSON text, or the typed truncation marker JSON.
    pub arguments_json: String,
    /// Whether the tool is built into OMP or dispatched as a host tool.
    pub origin: ToolOrigin,
}

/// Persisted `tool_call_finished` payload.
///
/// `resultJson` is a JSON string capped at [`SESSION_RESULT_JSON_MAX_BYTES`].
/// Over-cap results are replaced with the typed [`SessionTruncationMarker`]
/// JSON object and set `truncated: true`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionToolCallFinished {
    /// Stable tool call id.
    pub tool_call_id: EntityId,
    /// Tool name.
    pub tool_name: String,
    /// Whether the tool call failed.
    pub is_error: bool,
    /// Tool result as JSON text, or the typed truncation marker JSON.
    pub result_json: String,
    /// True when `resultJson` was replaced by the truncation marker.
    pub truncated: bool,
}

/// Typed marker serialized into `argumentsJson` or `resultJson` when tool
/// payload content exceeds its byte cap (ADR 0004).
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTruncationMarker {
    /// Always true when the marker replaced the original payload.
    pub truncated: bool,
    /// Maximum byte cap that was exceeded.
    pub limit_bytes: U53,
    /// Original payload byte length before replacement.
    pub original_bytes: U53,
}

impl SessionTruncationMarker {
    /// Serialize this marker to the canonical compact JSON string stored
    /// inside `argumentsJson` or `resultJson` (sorted object keys).
    pub fn to_json_string(&self) -> String {
        let value = serde_json::to_value(self).expect("session truncation marker is plain JSON");
        serde_json::to_string(&value).expect("session truncation marker is plain JSON")
    }
}

/// Persisted `turn_failed` payload.
///
/// Carries only raw typed adapter fields (`stopReason`, `errorStatus`,
/// `errorId`, `retryable`) plus the optional redacted `errorMessage` capped at
/// [`SESSION_ERROR_MESSAGE_MAX_BYTES`]. Prose is never parsed or classified;
/// cut-off classification belongs to `tessik-core` and uses the typed fields.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTurnFailed {
    /// Optional failed user message id in the normalized transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<EntityId>,
    /// Raw normalized stop reason string.
    pub stop_reason: String,
    /// Raw provider HTTP status when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_status: Option<u16>,
    /// Raw OMP error bitmask when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_id: Option<U53>,
    /// Whether the adapter marked the failure retryable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    /// Redacted error detail capped at [`SESSION_ERROR_MESSAGE_MAX_BYTES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

/// Persisted `context_compacted` payload.
///
/// Every field is optional and omitted when absent; absent token counts stay
/// absent rather than becoming zero.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionContextCompacted {
    /// Compaction reason when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Compaction action when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Token count before compaction when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_before: Option<U53>,
    /// Token count after compaction when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_after: Option<U53>,
}

/// Persisted `model_changed` payload.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionModelChanged {
    /// Provider selected after the change.
    pub provider: Provider,
    /// Provider model id selected after the change.
    pub model_id: String,
    /// Thinking level selected after the change, omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
}

/// Persisted `notice` payload.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNotice {
    /// Notice severity.
    pub level: NoticeLevel,
    /// Notice text.
    pub message: String,
}

/// Live-only `assistant_delta` and `thinking_delta` payload.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDelta {
    /// Message the delta belongs to.
    pub message_id: EntityId,
    /// Incremental text or thinking content.
    pub delta: String,
}

/// Live-only `steering_updated` payload.
///
/// Reports the current queued and live steering counts without encoding
/// message bodies.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSteeringUpdated {
    /// Messages queued with OMP `steer`.
    pub queued_steering: u32,
    /// Messages queued with OMP `follow_up`.
    pub queued_follow_up: u32,
    /// Messages delivered by mid-turn steering.
    pub live_steered: u32,
}

/// Live-only `session_status` payload.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatusPayload {
    /// Current Session status state.
    pub state: SessionStatusState,
}

/// Live-only `process_exited` payload.
///
/// `exitCode` is omitted when the child terminated without an exit code, such
/// as signal termination; absent codes are never defaulted to zero.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionProcessExited {
    /// Process exit code when the child reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// Live-only `session_snapshot` payload sent first after stream subscribe.
///
/// `activeMessage` is omitted when no turn is active; `pendingTools` is empty
/// when no tool calls are outstanding.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshotPayload {
    /// Current Session status state.
    pub state: SessionStatusState,
    /// In-flight assistant message when a turn is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_message: Option<SessionActiveMessage>,
    /// Tool calls currently awaiting a result.
    pub pending_tools: Vec<SessionPendingTool>,
}

/// In-flight assistant message carried by a live Session snapshot.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionActiveMessage {
    /// Message id of the active assistant message.
    pub message_id: EntityId,
    /// Blocks completed so far for the active message.
    pub blocks: Vec<AssistantBlock>,
}

/// One pending tool call carried by a live Session snapshot.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPendingTool {
    /// Stable tool call id.
    pub tool_call_id: EntityId,
    /// Tool name.
    pub tool_name: String,
}
