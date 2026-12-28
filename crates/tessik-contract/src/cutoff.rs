//! Provider cut-off wire types, record shape, and durable events (ADR 0005).
//!
//! Cut-offs are classified in `tessik-core` from raw typed adapter fields
//! (`stopReason`, `errorStatus`, `errorId`, `retryable`) plus host key state;
//! `errorMessage` prose never travels on these wire types. Record and event
//! payloads carry compact typed facts and entity references only, never prompt
//! text.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use typeshare::{U53, typeshare};

use crate::{EntityId, EventActor, EventRefs, Sequence, Timestamp};

/// Closed set of provider cut-off kinds (ADR 0005).
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CutoffKind {
    /// The selected provider key is absent or the OS keychain is unavailable.
    AuthMissing,
    /// The provider rejected the saved key.
    AuthRejected,
    /// The provider is rate limiting requests.
    RateLimited,
    /// The failed turn exceeded the model context window.
    ContextOverflow,
    /// A transient network or timeout failure.
    NetworkTransient,
    /// Any other failed turn.
    Unknown,
}

impl CutoffKind {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AuthMissing => "auth_missing",
            Self::AuthRejected => "auth_rejected",
            Self::RateLimited => "rate_limited",
            Self::ContextOverflow => "context_overflow",
            Self::NetworkTransient => "network_transient",
            Self::Unknown => "unknown",
        }
    }

    /// Parse a canonical wire label, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auth_missing" => Some(Self::AuthMissing),
            "auth_rejected" => Some(Self::AuthRejected),
            "rate_limited" => Some(Self::RateLimited),
            "context_overflow" => Some(Self::ContextOverflow),
            "network_transient" => Some(Self::NetworkTransient),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

impl FromStr for CutoffKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown cutoff kind: {value}"))
    }
}

/// Lifecycle status of one durable `turn_cutoffs` row (ADR 0005).
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnCutoffStatus {
    /// The cut-off pauses the affected Session.
    Open,
    /// The cut-off was resolved and the Session resumes.
    Resolved,
    /// The cut-off was dismissed without resuming a retry.
    Dismissed,
}

impl TurnCutoffStatus {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Resolved => "resolved",
            Self::Dismissed => "dismissed",
        }
    }

    /// Parse a canonical wire label, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "open" => Some(Self::Open),
            "resolved" => Some(Self::Resolved),
            "dismissed" => Some(Self::Dismissed),
            _ => None,
        }
    }
}

impl FromStr for TurnCutoffStatus {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown cutoff status: {value}"))
    }
}

/// One durable turn cut-off row (ADR 0005).
///
/// Nullable scope references, raw typed adapter fields, lifecycle timestamps,
/// and `cardId`/`failedMessageId` encode as explicit `null`, matching
/// [`crate::Card`] and [`crate::Wake`]. Prompts, transcripts, and provider
/// error prose never appear here; `failedMessageId` references the normalized
/// transcript user message instead.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCutoff {
    pub id: EntityId,
    pub session_id: EntityId,
    pub project_id: Option<EntityId>,
    pub task_id: Option<EntityId>,
    pub drone_id: Option<EntityId>,
    pub kind: CutoffKind,
    pub stop_reason: String,
    pub error_status: Option<u16>,
    pub error_id: Option<U53>,
    pub retryable: Option<bool>,
    pub failed_message_id: Option<EntityId>,
    pub card_id: Option<EntityId>,
    pub status: TurnCutoffStatus,
    pub created_at: Timestamp,
    pub resolved_at: Option<Timestamp>,
}

/// Compact payload carried by the durable `turn_cutoff_opened` event.
///
/// Self-contained typed facts only: ids, kind, status, and the raw typed
/// adapter failure fields. Absent optional fields are omitted; `errorMessage`
/// prose, prompts, and transcript bodies never travel in event payloads.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCutoffOpenedPayload {
    pub cutoff_id: EntityId,
    pub session_id: EntityId,
    pub kind: CutoffKind,
    pub status: TurnCutoffStatus,
    pub stop_reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_id: Option<U53>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_message_id: Option<EntityId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_id: Option<EntityId>,
}

/// Wire shape of the durable `turn_cutoff_opened` event.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCutoffOpenedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: TurnCutoffOpenedPayload,
}

/// Wire event type string for the durable `turn_cutoff_opened` event.
pub const EVENT_TURN_CUTOFF_OPENED: &str = "turn_cutoff_opened";

/// Compact payload carried by the durable `turn_cutoff_resolved` event.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCutoffResolvedPayload {
    pub cutoff_id: EntityId,
    pub session_id: EntityId,
    pub kind: CutoffKind,
    pub status: TurnCutoffStatus,
}

/// Wire shape of the durable `turn_cutoff_resolved` event.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCutoffResolvedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: TurnCutoffResolvedPayload,
}

/// Wire event type string for the durable `turn_cutoff_resolved` event.
pub const EVENT_TURN_CUTOFF_RESOLVED: &str = "turn_cutoff_resolved";

/// Compact payload carried by the durable `turn_cutoff_dismissed` event.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCutoffDismissedPayload {
    pub cutoff_id: EntityId,
    pub session_id: EntityId,
    pub kind: CutoffKind,
    pub status: TurnCutoffStatus,
}

/// Wire shape of the durable `turn_cutoff_dismissed` event.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCutoffDismissedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: TurnCutoffDismissedPayload,
}

/// Wire event type string for the durable `turn_cutoff_dismissed` event.
pub const EVENT_TURN_CUTOFF_DISMISSED: &str = "turn_cutoff_dismissed";
