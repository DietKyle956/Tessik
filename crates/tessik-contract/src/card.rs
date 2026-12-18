//! Card wire types, shared bounds, and the strict authoring input schema.
//!
//! Cards have one strict shape with no `kind` field: non-empty `actions`
//! make a decision and an empty action list makes a note (ADR 0006). The
//! freeform body lives in an immutable [`CardRevision`] and never rides on
//! the Card, snapshot, or event wire frames. Evidence belongs to a later
//! subsystem specification (TES-57) and is intentionally absent here.

use serde::{Deserialize, Serialize};
use typeshare::{U53, typeshare};

use crate::{EntityId, EventActor, EventRefs, Sequence, Timestamp};

/// Maximum Card body size in bytes (64 KiB).
pub const CARD_BODY_MAX_BYTES: usize = 65_536;

/// Maximum Card title length in characters.
pub const CARD_TITLE_MAX_CHARS: usize = 200;

/// Maximum Card action label length in characters.
pub const CARD_ACTION_LABEL_MAX_CHARS: usize = 120;

/// Maximum number of actions on one decision Card.
pub const CARD_ACTIONS_MAX: usize = 4;

/// Maximum total number of evidence pictures on one Card.
pub const CARD_PICTURES_MAX: usize = 12;

/// Maximum number of evidence check rows on one Card.
pub const CARD_CHECKS_MAX: usize = 32;

/// Maximum Card thread message body size in bytes (8 KiB).
pub const CARD_MESSAGE_BODY_MAX_BYTES: usize = 8_192;

/// Maximum size of each evidence text field (`whatChanged`, `verified`,
/// `risk`, `notDone`, picture caption/alt, check name/summary) in bytes
/// (4 KiB).
pub const CARD_EVIDENCE_TEXT_MAX_BYTES: usize = 4_096;

/// Maximum number of inline body scripts hashed into a Card frame CSP.
pub const CARD_BODY_SCRIPTS_MAX: usize = 32;

/// Maximum number of named body questions collected for one Card.
pub const CARD_QUESTIONS_MAX: usize = 64;

/// Maximum number of concurrent one-shot reads from a Card frame.
pub const CARD_PENDING_READS_MAX: usize = 16;

/// Maximum Card frame bridge value size in bytes (4 KiB).
pub const CARD_BRIDGE_VALUE_MAX_BYTES: usize = 4_096;

/// Maximum Card expand-state size in bytes (4 KiB).
pub const CARD_EXPAND_STATE_MAX_BYTES: usize = 4_096;

/// Maximum number of simultaneously mounted Card frames.
pub const CARD_MOUNTED_FRAMES_MAX: usize = 8;

/// Author of a Card. Host-stamped, never caller-supplied.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardAuthor {
    Mind,
    Drone,
    Host,
}

/// Lifecycle status of a Card.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardStatus {
    Open,
    Answered,
    Withdrawn,
}

/// Typed effect dispatched by host chrome when the Citizen chooses an
/// effect-bearing action.
///
/// Exactly the four ADR 0005 cut-off recovery effects. Unknown effect kinds
/// are refused; action ids never carry semantics.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum CardEffect {
    OpenProviderSettings,
    RetryTurn,
    UseOtherProvider,
    StartNewSession,
}

/// One typed action on a decision Card.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardAction {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub danger: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declines: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<CardEffect>,
}

/// Current state of a Card on the wire.
///
/// Nullable scope references and lifecycle timestamps encode as explicit
/// `null`, matching [`EventRefs`]. There is no body, evidence, or `kind`
/// field.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub id: EntityId,
    pub project_id: Option<EntityId>,
    pub task_id: Option<EntityId>,
    pub drone_id: Option<EntityId>,
    pub session_id: Option<EntityId>,
    pub author: CardAuthor,
    pub title: String,
    pub status: CardStatus,
    pub current_revision_id: EntityId,
    pub actions: Vec<CardAction>,
    pub read_at: Option<Timestamp>,
    pub answered_at: Option<Timestamp>,
    pub withdrawn_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Immutable body revision of a Card.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRevision {
    pub revision_id: EntityId,
    pub card_id: EntityId,
    pub body: String,
    pub sha256: String,
    pub revision_number: U53,
    pub created_at: Timestamp,
}

/// Card current-state snapshot entry.
///
/// Mirrors [`Card`] without bodies or evidence. Nullable scope references
/// and lifecycle timestamps encode as explicit `null`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardSnapshot {
    pub id: EntityId,
    pub project_id: Option<EntityId>,
    pub task_id: Option<EntityId>,
    pub drone_id: Option<EntityId>,
    pub session_id: Option<EntityId>,
    pub author: CardAuthor,
    pub title: String,
    pub status: CardStatus,
    pub current_revision_id: EntityId,
    pub actions: Vec<CardAction>,
    pub read_at: Option<Timestamp>,
    pub answered_at: Option<Timestamp>,
    pub withdrawn_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Compact payload carried by the durable `card_created` event.
///
/// Carries only ids, title, and status; never a body, actions, or evidence.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardCreatedPayload {
    pub card_id: EntityId,
    pub revision_id: EntityId,
    pub title: String,
    pub status: CardStatus,
}

/// Wire shape of the durable `card_created` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields through [`crate::EventPayload::from_card_created`]; this
/// specialized type makes the event schema explicit for clients and
/// fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardCreatedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: CardCreatedPayload,
}

/// Wire event type string for the durable `card_created` event.
pub const EVENT_CARD_CREATED: &str = "card_created";

/// Strict action schema for host-tool authoring input.
///
/// Authoring-only, not a wire type: unknown action flags are refused at the
/// parse boundary, unlike wire [`CardAction`] decoding which ignores unknown
/// JSON fields (ADR 0003, ADR 0006). Core validates ids, defaults, and
/// bounds and stamps the Card author and timestamps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CardActionAuthoring {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub danger: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declines: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<CardEffect>,
}

/// Strict host-tool input schema for `emit_card` (ADR 0007).
///
/// Authoring-only, not a wire type: unknown fields, including caller-supplied
/// `author` or `kind` flags, are refused at the parse boundary. Core owns
/// semantic validation (bounds, duplicate action ids, default count, author
/// effect gate, drone scope) and stamps the author, ids, and timestamps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CardAuthoring {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<EntityId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<EntityId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drone_id: Option<EntityId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<EntityId>,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub actions: Vec<CardActionAuthoring>,
}
