//! Wire contract shared by the Hub, Views, relay, CLI, and generated
//! TypeScript/Swift clients.
//!
//! `tessik-contract` is the single source of truth for protocol version,
//! wire types, error codes, and canonical JSON fixtures. No second
//! hand-written wire schema exists in TypeScript, Swift, relay, CLI, or
//! fixtures (ADR 0003).
//!
//! Wire conventions:
//!
//! - JSON field names are camelCase; event type strings are snake_case.
//! - Discriminated unions use adjacent `{type, content}` tagging; untagged
//!   enums and non-string map keys are not used.
//! - Timestamps are RFC3339 UTC strings; entity IDs are UUIDv7 strings;
//!   keys and signatures are base64url strings.
//! - Clients ignore unknown JSON fields. Minor protocol versions are
//!   additive only; a differing major version is `protocol_incompatible`.
//!
//! Canonical fixtures live under `contract/fixtures/` as compact single-line
//! JSON with alphabetically sorted keys and a trailing newline. Generated
//! outputs (`desktop/ui/src/contract/generated.ts` and
//! `ios/Sources/TessikContract/Generated.swift`) are produced by `xtask gen`
//! and must never be hand-edited.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use typeshare::{U53, typeshare};

/// Current protocol version as `major.minor.patch`.
pub const PROTOCOL_VERSION: &str = "1.0.0";

/// Event and snapshot sequence number within the record log.
///
/// A 53-bit unsigned integer so the value is exactly representable by
/// JavaScript numbers and Swift integers.
#[typeshare]
pub type Sequence = U53;

/// RFC3339 UTC timestamp string.
#[typeshare]
pub type Timestamp = String;

/// Opaque entity identifier string (UUIDv7).
#[typeshare]
pub type EntityId = String;

/// Base64url-encoded key or signature bytes.
#[typeshare]
pub type Base64Url = String;

/// Unauthenticated protocol metadata returned by `GET /api/meta`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaResponse {
    pub hub_name: String,
    pub protocol_version: String,
}

/// Stable contract error codes. New codes are additive within a major
/// version; clients treat an unknown code as a generic error.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidCommand,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    ProtocolIncompatible,
    RateLimited,
    Internal,
}

/// Error detail carried inside [`ErrorEnvelope`].
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub retryable: bool,
}

/// Single error envelope used by HTTP errors and non-fatal WebSocket errors.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

/// Hub-level settings included in an authenticated snapshot.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_name: Option<String>,
}

/// Placeholder snapshot entity for a project.
///
/// Populated by the project subsystem specification without changing the
/// snapshot envelope.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSnapshot {}

/// Placeholder snapshot entity for a task.
///
/// Populated by the task subsystem specification without changing the
/// snapshot envelope.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskSnapshot {}

/// Placeholder snapshot entity for a drone.
///
/// Populated by the drone subsystem specification without changing the
/// snapshot envelope.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DroneSnapshot {}

/// Placeholder snapshot entity for a session.
///
/// Populated by the session subsystem specification without changing the
/// snapshot envelope.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshot {}

/// Placeholder snapshot entity for a card.
///
/// Populated by the card subsystem specification without changing the
/// snapshot envelope.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardSnapshot {}

/// Placeholder snapshot entity for a device.
///
/// Populated by the device subsystem specification without changing the
/// snapshot envelope.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSnapshot {}

/// Placeholder snapshot entity for a standing direction.
///
/// Populated by the standing direction subsystem specification without
/// changing the snapshot envelope.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StandingDirectionSnapshot {}

/// Authenticated full-state snapshot at a record sequence number.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub protocol_version: String,
    pub record_id: EntityId,
    pub seq: Sequence,
    pub hub_name: String,
    pub projects: Vec<ProjectSnapshot>,
    pub tasks: Vec<TaskSnapshot>,
    pub drones: Vec<DroneSnapshot>,
    pub sessions: Vec<SessionSnapshot>,
    pub cards: Vec<CardSnapshot>,
    pub settings: Settings,
    pub devices: Vec<DeviceSnapshot>,
    pub standing_directions: Vec<StandingDirectionSnapshot>,
}

/// Actor kind recorded on an event.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorKind {
    Host,
    Mind,
    Drone,
}

/// Actor metadata attached to an event.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventActor {
    pub kind: ActorKind,
}

/// Entity references attached to an event.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventRefs {
    pub project_id: Option<EntityId>,
    pub task_id: Option<EntityId>,
    pub drone_id: Option<EntityId>,
    pub card_id: Option<EntityId>,
    pub session_id: Option<EntityId>,
}

/// Arbitrary JSON object payload carried by an event.
///
/// Payload schemas are defined by the subsystem specifications; the wire
/// envelope treats the payload as a flat JSON object.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct EventPayload {
    #[serde(flatten)]
    #[typeshare(skip)]
    pub fields: BTreeMap<String, serde_json::Value>,
}

impl EventPayload {
    /// Creates an empty event payload.
    pub fn empty() -> Self {
        Self {
            fields: BTreeMap::new(),
        }
    }

    /// Creates an event payload from a set of top-level JSON fields.
    pub fn from_fields(fields: BTreeMap<String, serde_json::Value>) -> Self {
        Self { fields }
    }

    /// Creates the payload for a `hub_name_set` event.
    ///
    /// The payload carries exactly the `hubName` field as a JSON string; the
    /// event envelope keeps the payload flat alongside the other event fields.
    pub fn from_hub_name_set(hub_name: &HubNameSet) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "hubName".to_string(),
            serde_json::Value::String(hub_name.hub_name.clone()),
        );
        Self { fields }
    }
}

/// Single authenticated record-stored event.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: EventPayload,
}

/// Event log page returned by the authenticated events endpoint.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsResponse {
    pub events: Vec<Event>,
}

/// Command request correlated with a caller-supplied idempotency id.
///
/// Repeating a `commandId` with the same command returns the stored result;
/// reusing it with a conflicting payload is refused with `conflict`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandRequest {
    pub command_id: EntityId,
    pub command: Command,
}

/// Host command union sent by authenticated clients.
///
/// Tagged adjacently with `type` (snake_case) and `content`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum Command {
    SetHubName(HubNameSet),
}

/// Payload for changing the Hub's displayed name.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubNameSet {
    pub hub_name: String,
}

/// Command response correlated with the originating command id.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandResponse {
    pub command_id: EntityId,
    pub result: CommandResult,
}

/// Host command result union.
///
/// Tagged adjacently with `type` (snake_case) and `content`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum CommandResult {
    HubNameSet(HubNameSet),
}

/// Wire shape of the durable `hub_name_set` event.
///
/// The generic [`Event`] wire envelope carries the same flat payload fields;
/// this specialized type makes the event schema explicit for clients and
/// fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubNameSetEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: HubNameSet,
}

/// Wire event type string for the durable `hub_name_set` event.
pub const EVENT_HUB_NAME_SET: &str = "hub_name_set";
