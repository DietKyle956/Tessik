//! Pure OMP frame normalization into the `tessik-contract` `SessionEvent`
//! union (ADR 0004).
//!
//! Raw OMP frame types and fields never leave this module: persisted events
//! carry only normalized payload fields, live-only deltas and status changes
//! stay ephemeral, and malformed or unknown frames yield an empty batch.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use tessik_contract::{
    AssistantBlock, NoticeLevel, Provider, SESSION_ARGUMENTS_JSON_MAX_BYTES,
    SESSION_ERROR_MESSAGE_MAX_BYTES, SESSION_RESULT_JSON_MAX_BYTES, SessionActiveMessage,
    SessionAssistantMessage, SessionContextCompacted, SessionDelta, SessionEvent,
    SessionModelChanged, SessionNotice, SessionPendingTool, SessionSnapshotPayload,
    SessionStatusPayload, SessionStatusState, SessionSteeringUpdated, SessionTextBlock,
    SessionThinkingBlock, SessionToolCallFinished, SessionToolCallStarted, SessionTruncationMarker,
    SessionTurnFailed, SessionUsage, SessionUserMessage, ThinkingLevel, ToolOrigin,
};
use tessik_core::redaction::{Redactor, redact_and_cap};
use tessik_core::secret::Secret;

use crate::rpc::protocol::{
    AGENT_END_FRAME_TYPE, PROMPT_RESULT_FRAME_TYPE, SESSION_SETTLED_FIELD,
    SESSION_SETTLED_FRAME_TYPE, TURN_END_FRAME_TYPE,
};

/// Usage reported by one assistant message in this Session.
///
/// The normalizer emits a fact for every valid `message_end` with usage,
/// including duplicate message ids; deduplication and persistence happen at
/// the Session write boundary.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageFact {
    pub session_id: String,
    pub message_id: String,
    pub provider: Option<Provider>,
    pub model_id: Option<String>,
    pub usage: SessionUsage,
}

/// Phase of one built-in tool execution frame recorded in the tool audit log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolAuditPhase {
    Started,
    Updated,
    Finished,
}

/// Typed audit entry for one built-in tool execution frame.
///
/// Absent fields stay `None`; raw frame fields outside this set never leave
/// the normalizer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolAuditEntry {
    pub tool_call_id: String,
    pub tool_name: String,
    pub phase: ToolAuditPhase,
    pub arguments_json: Option<String>,
    pub result_json: Option<String>,
    pub is_error: Option<bool>,
    pub truncated: Option<bool>,
}

/// Normalized output of one raw OMP frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NormalizedBatch {
    pub events: Vec<SessionEvent>,
    pub usage: Option<UsageFact>,
}

/// Compaction facts remembered from the matching `auto_compaction_start`.
#[derive(Debug, Clone, Default)]
struct CompactionState {
    reason: Option<String>,
    action: Option<String>,
}

/// Stateful normalizer for one Session stream.
pub struct SessionNormalizer {
    session_id: String,
    redactor: Redactor,
    status: SessionStatusState,
    turn_active: bool,
    active_message: Option<SessionActiveMessage>,
    pending_tools: Vec<SessionPendingTool>,
    compaction: Option<CompactionState>,
    tool_audits: Vec<ToolAuditEntry>,
}

impl SessionNormalizer {
    /// Create a normalizer in the initial `Idle` state.
    pub fn new(session_id: String, redactor: Redactor) -> Self {
        Self {
            session_id,
            redactor,
            status: SessionStatusState::Idle,
            turn_active: false,
            active_message: None,
            pending_tools: Vec::new(),
            compaction: None,
            tool_audits: Vec::new(),
        }
    }

    /// Normalize one raw OMP frame. Unknown or malformed frames yield an
    /// empty batch and never panic.
    pub fn normalize(&mut self, frame: &Value) -> NormalizedBatch {
        let Some(frame_type) = frame.get("type").and_then(Value::as_str) else {
            return NormalizedBatch::default();
        };
        match frame_type {
            "message_end" => self.handle_message_end(frame),
            "tool_execution_start" => self.handle_tool_execution_start(frame),
            "tool_execution_update" => self.handle_tool_execution_update(frame),
            "tool_execution_end" => self.handle_tool_execution_end(frame),
            PROMPT_RESULT_FRAME_TYPE => self.handle_prompt_result(frame),
            "auto_compaction_start" => self.handle_auto_compaction_start(frame),
            "auto_compaction_end" => self.handle_auto_compaction_end(frame),
            "model_changed" => self.handle_model_changed(frame),
            "notice" => self.handle_notice(frame),
            "message_start" => {
                self.handle_message_start(frame);
                NormalizedBatch::default()
            }
            "message_update" => self.handle_message_update(frame),
            "queue_update" => self.handle_queue_update(frame),
            "agent_start" | "turn_start" => self.handle_turn_started(),
            TURN_END_FRAME_TYPE | AGENT_END_FRAME_TYPE | SESSION_SETTLED_FRAME_TYPE => {
                self.handle_terminal()
            }
            _ => NormalizedBatch::default(),
        }
    }

    /// Snapshot for the first live payload after stream subscribe.
    pub fn snapshot_event(&self) -> SessionEvent {
        SessionEvent::SessionSnapshot(SessionSnapshotPayload {
            state: self.status,
            active_message: self.active_message.clone(),
            pending_tools: self.pending_tools.clone(),
        })
    }

    /// Current live Session status.
    pub fn status(&self) -> SessionStatusState {
        self.status
    }

    /// Typed audit entries recorded for built-in tool execution frames.
    pub fn tool_audits(&self) -> &[ToolAuditEntry] {
        &self.tool_audits
    }

    /// Register a provider secret so later normalized frames redact it.
    pub(crate) fn register_secret(&mut self, secret: Secret) {
        self.redactor.register_secret(secret);
    }

    /// Mark the child exited and clear in-flight state.
    pub fn mark_exited(&mut self) -> Vec<SessionEvent> {
        self.clear_inflight();
        self.turn_active = false;
        self.compaction = None;
        let mut events = Vec::new();
        self.set_status(SessionStatusState::Exited, &mut events);
        events
    }

    /// Reset transport-bound state after a fresh child replaces a terminated
    /// connection, clearing exited status without emitting a transition.
    pub fn mark_restarted(&mut self) {
        self.clear_inflight();
        self.turn_active = false;
        self.compaction = None;
        self.status = SessionStatusState::Idle;
    }

    fn set_status(&mut self, next: SessionStatusState, events: &mut Vec<SessionEvent>) {
        if self.status != next {
            self.status = next;
            events.push(SessionEvent::SessionStatus(SessionStatusPayload {
                state: next,
            }));
        }
    }

    fn clear_inflight(&mut self) {
        self.active_message = None;
        self.pending_tools.clear();
    }

    fn handle_message_end(&mut self, frame: &Value) -> NormalizedBatch {
        let Some(message_id) = nonempty_str(frame, "messageId").map(str::to_owned) else {
            return NormalizedBatch::default();
        };
        let Some(message) = frame.get("message").and_then(Value::as_object) else {
            return NormalizedBatch::default();
        };
        match message.get("role").and_then(Value::as_str) {
            Some("user") => self.normalize_user_message(message_id, message),
            Some("assistant") => self.normalize_assistant_message(message_id, message),
            _ => NormalizedBatch::default(),
        }
    }

    fn normalize_user_message(
        &mut self,
        message_id: String,
        message: &Map<String, Value>,
    ) -> NormalizedBatch {
        let mut text = String::new();
        if let Some(blocks) = message.get("content").and_then(Value::as_array) {
            for block in blocks {
                if block.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(part) = block.get("text").and_then(Value::as_str)
                {
                    text.push_str(part);
                }
            }
        }
        let steering = message
            .get("steering")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        NormalizedBatch {
            events: vec![SessionEvent::UserMessage(SessionUserMessage {
                message_id,
                text,
                steering,
            })],
            usage: None,
        }
    }

    fn normalize_assistant_message(
        &mut self,
        message_id: String,
        message: &Map<String, Value>,
    ) -> NormalizedBatch {
        let Some(stop_reason) = message
            .get("stopReason")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return NormalizedBatch::default();
        };
        let blocks = parse_blocks(
            message
                .get("content")
                .and_then(Value::as_array)
                .map(Vec::as_slice),
        );
        let usage = parse_usage(message.get("usage"));
        let usage_fact = usage
            .clone()
            .map(|usage| self.usage_fact(&message_id, message, usage));
        self.active_message = None;
        NormalizedBatch {
            events: vec![SessionEvent::AssistantMessage(SessionAssistantMessage {
                message_id,
                blocks,
                stop_reason,
                usage,
            })],
            usage: usage_fact,
        }
    }

    fn usage_fact(
        &self,
        message_id: &str,
        message: &Map<String, Value>,
        usage: SessionUsage,
    ) -> UsageFact {
        UsageFact {
            session_id: self.session_id.clone(),
            message_id: message_id.to_owned(),
            provider: parse_provider(message.get("provider")),
            model_id: parse_model_id(message.get("model")),
            usage,
        }
    }

    fn handle_tool_execution_start(&mut self, frame: &Value) -> NormalizedBatch {
        let Some(tool_call_id) = nonempty_str(frame, "toolCallId").map(str::to_owned) else {
            return NormalizedBatch::default();
        };
        let Some(tool_name) = nonempty_str(frame, "toolName").map(str::to_owned) else {
            return NormalizedBatch::default();
        };
        let Some(args) = frame.get("args") else {
            return NormalizedBatch::default();
        };
        let Some(raw_arguments) = compact_json(args) else {
            return NormalizedBatch::default();
        };
        let (arguments_json, _) = cap_json(raw_arguments, SESSION_ARGUMENTS_JSON_MAX_BYTES);
        // The contract intentionally has no `truncated` field on started
        // (TES-61/ADR mismatch resolution); an over-cap `argumentsJson`
        // carries the typed marker instead, which itself signals truncation.
        if let Some(existing) = self
            .pending_tools
            .iter_mut()
            .find(|tool| tool.tool_call_id == tool_call_id)
        {
            existing.tool_name = tool_name.clone();
        } else {
            self.pending_tools.push(SessionPendingTool {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
            });
        }
        self.tool_audits.push(ToolAuditEntry {
            tool_call_id: tool_call_id.clone(),
            tool_name: tool_name.clone(),
            phase: ToolAuditPhase::Started,
            arguments_json: Some(arguments_json.clone()),
            result_json: None,
            is_error: None,
            truncated: None,
        });
        NormalizedBatch {
            events: vec![SessionEvent::ToolCallStarted(SessionToolCallStarted {
                tool_call_id,
                tool_name,
                arguments_json,
                origin: ToolOrigin::BuiltIn,
            })],
            usage: None,
        }
    }

    fn handle_tool_execution_update(&mut self, frame: &Value) -> NormalizedBatch {
        let Some(tool_call_id) = nonempty_str(frame, "toolCallId").map(str::to_owned) else {
            return NormalizedBatch::default();
        };
        let Some(tool_name) = nonempty_str(frame, "toolName").map(str::to_owned) else {
            return NormalizedBatch::default();
        };

        // `tool_execution_update` streams execution progress for an existing
        // tool invocation. It does not define a new tool or rename one, so
        // `pendingTools` stays unchanged; only the typed audit entry records
        // the reported fields below. When both `result` and `partialResult`
        // are present, the full `result` field takes precedence.
        let mut truncated = None;
        let arguments_json = match frame.get("args") {
            Some(args) => match compact_json(args) {
                Some(raw) => {
                    let (capped, was_truncated) = cap_json(raw, SESSION_ARGUMENTS_JSON_MAX_BYTES);
                    truncated = Some(was_truncated);
                    Some(capped)
                }
                None => None,
            },
            None => None,
        };
        let result_source = frame.get("result").or_else(|| frame.get("partialResult"));
        let result_json = match result_source {
            Some(result) => match compact_json(result) {
                Some(raw) => {
                    let (capped, was_truncated) = cap_json(raw, SESSION_RESULT_JSON_MAX_BYTES);
                    truncated = Some(truncated.unwrap_or(false) || was_truncated);
                    Some(capped)
                }
                None => None,
            },
            None => None,
        };
        let is_error = frame.get("isError").and_then(Value::as_bool);
        self.tool_audits.push(ToolAuditEntry {
            tool_call_id,
            tool_name,
            phase: ToolAuditPhase::Updated,
            arguments_json,
            result_json,
            is_error,
            truncated,
        });
        NormalizedBatch::default()
    }

    fn handle_tool_execution_end(&mut self, frame: &Value) -> NormalizedBatch {
        let Some(tool_call_id) = nonempty_str(frame, "toolCallId").map(str::to_owned) else {
            return NormalizedBatch::default();
        };
        let Some(tool_name) = nonempty_str(frame, "toolName").map(str::to_owned) else {
            return NormalizedBatch::default();
        };
        let Some(is_error) = frame.get("isError").and_then(Value::as_bool) else {
            return NormalizedBatch::default();
        };
        let Some(result) = frame.get("result") else {
            return NormalizedBatch::default();
        };
        let Some(raw_result) = compact_json(result) else {
            return NormalizedBatch::default();
        };
        let (result_json, truncated) = cap_json(raw_result, SESSION_RESULT_JSON_MAX_BYTES);
        self.pending_tools
            .retain(|tool| tool.tool_call_id != tool_call_id);
        self.tool_audits.push(ToolAuditEntry {
            tool_call_id: tool_call_id.clone(),
            tool_name: tool_name.clone(),
            phase: ToolAuditPhase::Finished,
            arguments_json: None,
            result_json: Some(result_json.clone()),
            is_error: Some(is_error),
            truncated: Some(truncated),
        });
        NormalizedBatch {
            events: vec![SessionEvent::ToolCallFinished(SessionToolCallFinished {
                tool_call_id,
                tool_name,
                is_error,
                result_json,
                truncated,
            })],
            usage: None,
        }
    }

    fn handle_prompt_result(&mut self, frame: &Value) -> NormalizedBatch {
        let status = frame.get("status").and_then(Value::as_str);
        let mut events = Vec::new();
        if status == Some("error") {
            let Some(error) = frame.get("error").and_then(Value::as_object) else {
                return NormalizedBatch::default();
            };
            let Some(stop_reason) = error
                .get("stopReason")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                return NormalizedBatch::default();
            };
            let message_id = frame
                .get("messageId")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .or_else(|| {
                    error
                        .get("messageId")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                })
                .map(str::to_owned);
            let error_status = error
                .get("errorStatus")
                .and_then(Value::as_u64)
                .and_then(|value| u16::try_from(value).ok());
            let retryable = error.get("retryable").and_then(Value::as_bool);
            let error_message = error
                .get("errorMessage")
                .and_then(Value::as_str)
                .map(|raw| redact_and_cap(raw, &self.redactor, SESSION_ERROR_MESSAGE_MAX_BYTES));
            events.push(SessionEvent::TurnFailed(SessionTurnFailed {
                message_id,
                stop_reason,
                error_status,
                error_id: parse_u53(error.get("errorId")),
                retryable,
                error_message,
            }));
        }
        if let Some(settled) = frame.get(SESSION_SETTLED_FIELD).and_then(Value::as_bool) {
            if settled {
                self.clear_inflight();
                self.turn_active = false;
                self.compaction = None;
                self.set_status(SessionStatusState::Idle, &mut events);
            } else {
                self.turn_active = true;
                self.set_status(SessionStatusState::Busy, &mut events);
            }
        }
        NormalizedBatch {
            events,
            usage: None,
        }
    }

    fn handle_auto_compaction_start(&mut self, frame: &Value) -> NormalizedBatch {
        self.compaction = Some(CompactionState {
            reason: frame
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned),
            action: frame
                .get("action")
                .and_then(Value::as_str)
                .map(str::to_owned),
        });
        let mut events = Vec::new();
        self.set_status(SessionStatusState::Compacting, &mut events);
        NormalizedBatch {
            events,
            usage: None,
        }
    }

    fn handle_auto_compaction_end(&mut self, frame: &Value) -> NormalizedBatch {
        let remembered = self.compaction.take();
        let reason = remembered.as_ref().and_then(|state| state.reason.clone());
        let action = frame
            .get("action")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| remembered.as_ref().and_then(|state| state.action.clone()));
        let result = frame.get("result");
        let mut events = vec![SessionEvent::ContextCompacted(SessionContextCompacted {
            reason,
            action,
            tokens_before: parse_u53(result.and_then(|value| value.get("tokensBefore"))),
            tokens_after: parse_u53(result.and_then(|value| value.get("tokensAfter"))),
        })];
        let next = if self.turn_active {
            SessionStatusState::Busy
        } else {
            SessionStatusState::Idle
        };
        self.set_status(next, &mut events);
        NormalizedBatch {
            events,
            usage: None,
        }
    }

    fn handle_model_changed(&mut self, frame: &Value) -> NormalizedBatch {
        let Some(provider) = parse_provider(frame.get("provider")) else {
            return NormalizedBatch::default();
        };
        let Some(model_id) = nonempty_str(frame, "modelId").map(str::to_owned) else {
            return NormalizedBatch::default();
        };
        let thinking_level = frame
            .get("thinkingLevel")
            .and_then(Value::as_str)
            .and_then(ThinkingLevel::parse);
        NormalizedBatch {
            events: vec![SessionEvent::ModelChanged(SessionModelChanged {
                provider,
                model_id,
                thinking_level,
            })],
            usage: None,
        }
    }

    fn handle_notice(&mut self, frame: &Value) -> NormalizedBatch {
        let Some(level) =
            frame
                .get("level")
                .and_then(Value::as_str)
                .and_then(|level| match level {
                    "info" => Some(NoticeLevel::Info),
                    "warning" => Some(NoticeLevel::Warning),
                    "error" => Some(NoticeLevel::Error),
                    _ => None,
                })
        else {
            return NormalizedBatch::default();
        };
        let Some(message) = frame.get("message").and_then(Value::as_str) else {
            return NormalizedBatch::default();
        };
        NormalizedBatch {
            events: vec![SessionEvent::Notice(SessionNotice {
                level,
                message: message.to_owned(),
            })],
            usage: None,
        }
    }

    fn handle_message_start(&mut self, frame: &Value) {
        let Some(message_id) = nonempty_str(frame, "messageId").map(str::to_owned) else {
            return;
        };
        let Some(message) = frame.get("message").filter(|value| value.is_object()) else {
            return;
        };
        if let Some(role) = message.get("role")
            && role.as_str() != Some("assistant")
        {
            return;
        }
        let blocks = parse_blocks(
            message
                .get("content")
                .and_then(Value::as_array)
                .map(Vec::as_slice),
        );
        self.active_message = Some(SessionActiveMessage { message_id, blocks });
    }

    fn handle_message_update(&mut self, frame: &Value) -> NormalizedBatch {
        let Some(message_id) = nonempty_str(frame, "messageId").map(str::to_owned) else {
            return NormalizedBatch::default();
        };
        let message = frame.get("message");
        if let Some(role) = message.and_then(|value| value.get("role"))
            && role.as_str() != Some("assistant")
        {
            return NormalizedBatch::default();
        }
        let assistant_event = frame.get("assistantMessageEvent");
        let delta_kind = match assistant_event
            .and_then(|value| value.get("type"))
            .and_then(Value::as_str)
        {
            Some("text_delta") => Some(DeltaKind::Text),
            Some("thinking_delta") => Some(DeltaKind::Thinking),
            _ => None,
        };
        let delta = assistant_event
            .and_then(|value| value.get("delta"))
            .and_then(Value::as_str);
        let content_items = message
            .and_then(|value| value.get("content"))
            .and_then(Value::as_array)
            .map(Vec::as_slice);
        let mut events = Vec::new();
        if let (Some(kind), Some(delta)) = (delta_kind, delta) {
            events.push(match kind {
                DeltaKind::Text => SessionEvent::AssistantDelta(SessionDelta {
                    message_id: message_id.clone(),
                    delta: delta.to_owned(),
                }),
                DeltaKind::Thinking => SessionEvent::ThinkingDelta(SessionDelta {
                    message_id: message_id.clone(),
                    delta: delta.to_owned(),
                }),
            });
            if let Some(items) = content_items {
                self.active_message = Some(SessionActiveMessage {
                    message_id,
                    blocks: parse_blocks(Some(items)),
                });
            } else {
                let content_index = assistant_event
                    .and_then(|value| value.get("contentIndex"))
                    .and_then(Value::as_u64)
                    .and_then(|index| usize::try_from(index).ok());
                self.apply_delta(&message_id, kind, delta, content_index);
            }
        } else if let Some(items) = content_items {
            self.active_message = Some(SessionActiveMessage {
                message_id,
                blocks: parse_blocks(Some(items)),
            });
        }
        NormalizedBatch {
            events,
            usage: None,
        }
    }

    fn apply_delta(
        &mut self,
        message_id: &str,
        kind: DeltaKind,
        delta: &str,
        content_index: Option<usize>,
    ) {
        if self
            .active_message
            .as_ref()
            .map(|active| active.message_id.as_str())
            != Some(message_id)
        {
            self.active_message = Some(SessionActiveMessage {
                message_id: message_id.to_owned(),
                blocks: Vec::new(),
            });
        }
        let Some(active) = self.active_message.as_mut() else {
            return;
        };
        match content_index {
            Some(index) if index < active.blocks.len() => {
                if !append_delta(&mut active.blocks[index], kind, delta) {
                    active.blocks[index] = delta_block(kind, delta);
                }
            }
            Some(_) => active.blocks.push(delta_block(kind, delta)),
            None => {
                if let Some(block) = active
                    .blocks
                    .iter_mut()
                    .rev()
                    .find(|block| block_matches(block, kind))
                {
                    append_delta(block, kind, delta);
                } else {
                    active.blocks.push(delta_block(kind, delta));
                }
            }
        }
    }

    fn handle_queue_update(&mut self, frame: &Value) -> NormalizedBatch {
        let count = |key: &str| {
            frame
                .get(key)
                .and_then(Value::as_array)
                .map_or(0, |items| u32::try_from(items.len()).unwrap_or(u32::MAX))
        };
        let live_steered = frame
            .get("liveSteered")
            .and_then(Value::as_u64)
            .map_or(0, |value| u32::try_from(value).unwrap_or(u32::MAX));
        NormalizedBatch {
            events: vec![SessionEvent::SteeringUpdated(SessionSteeringUpdated {
                queued_steering: count("steering"),
                queued_follow_up: count("followUp"),
                live_steered,
            })],
            usage: None,
        }
    }

    fn handle_turn_started(&mut self) -> NormalizedBatch {
        self.turn_active = true;
        let mut events = Vec::new();
        self.set_status(SessionStatusState::Busy, &mut events);
        NormalizedBatch {
            events,
            usage: None,
        }
    }

    fn handle_terminal(&mut self) -> NormalizedBatch {
        self.clear_inflight();
        self.turn_active = false;
        self.compaction = None;
        let mut events = Vec::new();
        self.set_status(SessionStatusState::Idle, &mut events);
        NormalizedBatch {
            events,
            usage: None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum DeltaKind {
    Text,
    Thinking,
}

fn block_matches(block: &AssistantBlock, kind: DeltaKind) -> bool {
    matches!(
        (block, kind),
        (AssistantBlock::Text(_), DeltaKind::Text)
            | (AssistantBlock::Thinking(_), DeltaKind::Thinking)
    )
}

fn append_delta(block: &mut AssistantBlock, kind: DeltaKind, delta: &str) -> bool {
    match (block, kind) {
        (AssistantBlock::Text(text), DeltaKind::Text) => {
            text.text.push_str(delta);
            true
        }
        (AssistantBlock::Thinking(thinking), DeltaKind::Thinking) => {
            thinking.thinking.push_str(delta);
            true
        }
        _ => false,
    }
}

fn delta_block(kind: DeltaKind, delta: &str) -> AssistantBlock {
    match kind {
        DeltaKind::Text => AssistantBlock::Text(SessionTextBlock {
            text: delta.to_owned(),
        }),
        DeltaKind::Thinking => AssistantBlock::Thinking(SessionThinkingBlock {
            thinking: delta.to_owned(),
        }),
    }
}

fn nonempty_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn parse_blocks(items: Option<&[Value]>) -> Vec<AssistantBlock> {
    let mut blocks = Vec::new();
    let Some(items) = items else {
        return blocks;
    };
    for item in items {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    blocks.push(AssistantBlock::Text(SessionTextBlock {
                        text: text.to_owned(),
                    }));
                }
            }
            Some("thinking") => {
                if let Some(thinking) = item.get("thinking").and_then(Value::as_str) {
                    blocks.push(AssistantBlock::Thinking(SessionThinkingBlock {
                        thinking: thinking.to_owned(),
                    }));
                }
            }
            _ => {}
        }
    }
    blocks
}

fn parse_provider(value: Option<&Value>) -> Option<Provider> {
    let raw = value?.as_str()?;
    serde_json::from_value::<Provider>(Value::String(raw.to_owned())).ok()
}

fn parse_model_id(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
        .map(str::to_owned)
}

/// Deserialize a JSON number into the contract integer type at the call site
/// (U53 fields), keeping this module independent of the contract's integer
/// dependency.
fn parse_u53<T: DeserializeOwned>(value: Option<&Value>) -> Option<T> {
    serde_json::from_value(value?.clone()).ok()
}

fn parse_cost(cost: Option<&Value>, key: &str) -> Option<f64> {
    cost.and_then(Value::as_object)
        .and_then(|object| object.get(key))
        .and_then(Value::as_f64)
}

fn parse_usage(raw: Option<&Value>) -> Option<SessionUsage> {
    let usage = raw?.as_object()?;
    let cost = usage.get("cost");
    Some(SessionUsage {
        input_tokens: parse_u53(usage.get("input"))?,
        output_tokens: parse_u53(usage.get("output"))?,
        cache_read_tokens: parse_u53(usage.get("cacheRead"))?,
        cache_write_tokens: parse_u53(usage.get("cacheWrite"))?,
        total_tokens: parse_u53(usage.get("totalTokens"))?,
        reasoning_tokens: parse_u53(usage.get("reasoningTokens")),
        context_tokens: parse_u53(usage.get("contextTokens")),
        cost_input_usd: parse_cost(cost, "input"),
        cost_output_usd: parse_cost(cost, "output"),
        cost_cache_read_usd: parse_cost(cost, "cacheRead"),
        cost_cache_write_usd: parse_cost(cost, "cacheWrite"),
        cost_total_usd: parse_cost(cost, "total"),
    })
}

fn truncation_marker(limit_bytes: usize, original_bytes: usize) -> SessionTruncationMarker {
    let limit_bytes: u64 = u64::try_from(limit_bytes).expect("cap fits u64");
    let original_bytes: u64 = u64::try_from(original_bytes).expect("payload length fits u64");
    SessionTruncationMarker {
        truncated: true,
        limit_bytes: parse_u53(Some(&Value::from(limit_bytes)))
            .expect("cap fits contract U53 range"),
        original_bytes: parse_u53(Some(&Value::from(original_bytes)))
            .expect("payload length fits contract U53 range"),
    }
}

fn compact_json(value: &Value) -> Option<String> {
    serde_json::to_string(value).ok()
}

fn cap_json(raw: String, max_bytes: usize) -> (String, bool) {
    let original_bytes = raw.len();
    if original_bytes > max_bytes {
        (
            truncation_marker(max_bytes, original_bytes).to_json_string(),
            true,
        )
    } else {
        (raw, false)
    }
}
