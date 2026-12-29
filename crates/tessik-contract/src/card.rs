//! Card wire types, shared bounds, and the strict authoring input schema.
//!
//! Cards have one strict shape with no `kind` field: non-empty `actions`
//! make a decision and an empty action list makes a note (ADR 0006). The
//! freeform body lives in an immutable [`CardRevision`] and never rides on
//! the Card, snapshot, or event wire frames. Card evidence rides the Card as
//! typed text, ordered picture references, and check rows (ADR 0006, 0012);
//! snapshots carry only its structured picture and check metadata.

use serde::{Deserialize, Serialize};
use typeshare::{U53, typeshare};

use crate::{EntityId, EventActor, EventRefs, ModelRole, Provider, Sequence, Timestamp};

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

/// Maximum size of a failed Card effect error message in bytes (1 KiB).
pub const CARD_EFFECT_ERROR_MAX_BYTES: usize = 1024;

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

/// Payload for the `open_provider_settings` effect (ADR 0005).
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardEffectOpenProviderSettings {
    /// Provider whose settings the Citizen should open.
    pub provider: Provider,
}

/// Payload for the `retry_turn` effect (ADR 0005).
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardEffectRetryTurn {
    /// Cut-off whose paused turn is retried.
    pub cutoff_id: EntityId,
}

/// Payload for the `use_other_provider` effect (ADR 0005).
///
/// Nullable `cutoffId` encodes as explicit `null`. A `null` cutoff means
/// role-override-only re-pinning with no paused turn retry (TES-85).
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardEffectUseOtherProvider {
    /// Model role re-pinned to the other provider.
    pub target_role: ModelRole,
    /// Provider the role is re-pinned to.
    pub provider: Provider,
    /// Cut-off whose paused turn is retried after re-pinning. `None` encodes
    /// as explicit `null` and means role-override-only (no paused turn retry).
    pub cutoff_id: Option<EntityId>,
}

/// Payload for the `start_new_session` effect (ADR 0005).
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardEffectStartNewSession {
    /// Cut-off whose paused turn is retried in a new Session.
    pub cutoff_id: EntityId,
}

/// Typed effect dispatched by host chrome when the Citizen chooses an
/// effect-bearing action.
///
/// Exactly the four ADR 0005 cut-off recovery effects. Unknown effect kinds
/// are refused; action ids never carry semantics. Each variant carries its
/// typed payload under the adjacent `content` key.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum CardEffect {
    OpenProviderSettings(CardEffectOpenProviderSettings),
    RetryTurn(CardEffectRetryTurn),
    UseOtherProvider(CardEffectUseOtherProvider),
    StartNewSession(CardEffectStartNewSession),
}

/// Status of one evidence check row or check fact.
///
/// Unknown statuses are refused on decode (ADR 0006, ADR 0012).
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Running,
    Passed,
    Failed,
    Skipped,
    Unknown,
}

/// Origin of a recorded check fact.
///
/// Unknown sources are refused on decode (ADR 0012).
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckSource {
    Local,
    Github,
}

/// One ordered evidence picture reference.
///
/// Artifacts are referenced by id only, never embedded bytes. `isNew` is
/// allowed only on an after picture (ADR 0006).
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardPicture {
    pub artifact_id: EntityId,
    pub caption: String,
    pub alt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_new: Option<bool>,
}

/// Ordered before and after evidence picture lists.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardPictures {
    pub before: Vec<CardPicture>,
    pub after: Vec<CardPicture>,
}

/// One bounded check row carried by Card evidence.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardCheck {
    pub name: String,
    pub status: CheckStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_artifact_id: Option<EntityId>,
}

/// Typed evidence bundle carried by a Card (ADR 0006).
///
/// The four narrative text fields are required when evidence is present;
/// pictures and checks reference artifacts by id only.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardEvidence {
    pub what_changed: String,
    pub verified: String,
    pub risk: String,
    pub not_done: String,
    pub pictures: CardPictures,
    pub checks: Vec<CardCheck>,
}

impl CardEvidence {
    /// Structured evidence projection for snapshots.
    ///
    /// Omits the four narrative text fields so Card prose never rides in
    /// snapshot frames (ADR 0006).
    pub fn snapshot(&self) -> CardEvidenceSnapshot {
        CardEvidenceSnapshot {
            pictures: self.pictures.clone(),
            checks: self.checks.clone(),
        }
    }
}

/// Structured evidence metadata carried by a Card snapshot.
///
/// Exposes picture references and check rows without the narrative
/// `whatChanged`, `verified`, `risk`, or `notDone` text (ADR 0006).
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardEvidenceSnapshot {
    pub pictures: CardPictures,
    pub checks: Vec<CardCheck>,
}

/// One host-recorded check fact keyed to one commit SHA (ADR 0012).
///
/// Nullable `taskId` and `droneId` encode as explicit `null`; optional
/// `externalId`, `logArtifactId`, and `changeRef` are omitted when absent.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckFact {
    pub id: EntityId,
    pub repo_id: EntityId,
    pub task_id: Option<EntityId>,
    pub drone_id: Option<EntityId>,
    pub commit_sha: String,
    pub source: CheckSource,
    pub name: String,
    pub status: CheckStatus,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_artifact_id: Option<EntityId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_ref: Option<String>,
    pub observed_at: Timestamp,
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
/// `null`, matching [`EventRefs`]. There is no body or `kind` field;
/// evidence is present only when the Card carries it.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<CardEvidence>,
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

/// Immutable reply in a Card's thread, ordered by creation.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardMessage {
    pub id: EntityId,
    pub card_id: EntityId,
    pub author: CardAuthor,
    pub body: String,
    pub created_at: Timestamp,
}

/// One page of a Card's ordered thread messages.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardMessagesResponse {
    pub messages: Vec<CardMessage>,
    pub has_more: bool,
}

/// Card current-state snapshot entry.
///
/// Mirrors [`Card`] without bodies or evidence narrative text. Evidence,
/// when present, carries only pictures and checks. Nullable scope
/// references and lifecycle timestamps encode as explicit `null`.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<CardEvidenceSnapshot>,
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

/// Compact payload carried by the durable `card_revised` event.
///
/// Carries only ids, title, and status; never a body, actions, or evidence.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRevisedPayload {
    pub card_id: EntityId,
    pub revision_id: EntityId,
    pub title: String,
    pub status: CardStatus,
}

/// Wire shape of the durable `card_revised` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields through [`crate::EventPayload::from_card_revised`]; this
/// specialized type makes the event schema explicit for clients and
/// fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRevisedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: CardRevisedPayload,
}

/// Wire event type string for the durable `card_revised` event.
pub const EVENT_CARD_REVISED: &str = "card_revised";

/// One named question answer collected from a Card body.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardAnswer {
    pub name: String,
    pub value: String,
}

/// Command payload for answering a Card with one action.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnswerCard {
    pub card_id: EntityId,
    pub action_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Vec<CardAnswer>>,
}

/// Command result payload for an answered Card.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardAnswered {
    pub card_id: EntityId,
    pub resolution_id: EntityId,
}

/// Command payload for withdrawing an open Card.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WithdrawCard {
    pub card_id: EntityId,
}

/// Command result payload for a withdrawn Card.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardWithdrawn {
    pub card_id: EntityId,
}

/// Command payload for appending a reply to a Card's thread.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyToCard {
    pub card_id: EntityId,
    pub body: String,
}

/// Command result payload for a Card reply.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardReplied {
    pub card_id: EntityId,
    pub message_id: EntityId,
}

/// Command payload for marking a Card read.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkCardRead {
    pub card_id: EntityId,
}

/// Command result payload for a marked-read Card.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRead {
    pub card_id: EntityId,
}

/// Outcome recorded for a Card resolution.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum CardResolutionResult {
    ReplyChoice,
    EffectSucceeded(CardEffectSucceeded),
    EffectFailed(CardEffectFailure),
}

/// Successful typed effect outcome recorded on a Card resolution.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardEffectSucceeded {
    pub effect: CardEffect,
}

/// Failed typed effect outcome recorded on a Card resolution.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardEffectFailure {
    pub effect: CardEffect,
    pub message: String,
}

/// Single immutable resolution recorded when a Card is answered.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardResolution {
    pub resolution_id: EntityId,
    pub card_id: EntityId,
    pub revision_id: EntityId,
    pub action_id: String,
    pub answers: Vec<CardAnswer>,
    pub result: CardResolutionResult,
    pub created_at: Timestamp,
}

/// Compact payload carried by the durable `card_answered` event.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardAnsweredPayload {
    pub card_id: EntityId,
    pub revision_id: EntityId,
    pub action_id: String,
    pub resolution_id: EntityId,
    pub status: CardStatus,
}

/// Wire shape of the durable `card_answered` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields through [`crate::EventPayload::from_card_answered`]; this
/// specialized type makes the event schema explicit for clients and
/// fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardAnsweredEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: CardAnsweredPayload,
}

/// Wire event type string for the durable `card_answered` event.
pub const EVENT_CARD_ANSWERED: &str = "card_answered";

/// Compact payload carried by the durable `card_withdrawn` event.
///
/// Carries only ids, title, and status; never a body, actions, or evidence.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardWithdrawnPayload {
    pub card_id: EntityId,
    pub revision_id: EntityId,
    pub title: String,
    pub status: CardStatus,
}

/// Wire shape of the durable `card_withdrawn` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields through [`crate::EventPayload::from_card_withdrawn`]; this
/// specialized type makes the event schema explicit for clients and
/// fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardWithdrawnEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: CardWithdrawnPayload,
}

/// Wire event type string for the durable `card_withdrawn` event.
pub const EVENT_CARD_WITHDRAWN: &str = "card_withdrawn";

/// Compact payload carried by the durable `card_replied` event.
///
/// Carries only ids and status; never a body or author.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRepliedPayload {
    pub card_id: EntityId,
    pub message_id: EntityId,
    pub status: CardStatus,
}

/// Wire shape of the durable `card_replied` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields through [`crate::EventPayload::from_card_replied`]; this
/// specialized type makes the event schema explicit for clients and
/// fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRepliedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: CardRepliedPayload,
}

/// Wire event type string for the durable `card_replied` event.
pub const EVENT_CARD_REPLIED: &str = "card_replied";

/// Compact payload carried by the durable `card_read` event.
///
/// Carries only the Card id and status.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardReadPayload {
    pub card_id: EntityId,
    pub status: CardStatus,
}

/// Wire shape of the durable `card_read` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields through [`crate::EventPayload::from_card_read`]; this specialized
/// type makes the event schema explicit for clients and fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardReadEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: CardReadPayload,
}

/// Wire event type string for the durable `card_read` event.
pub const EVENT_CARD_READ: &str = "card_read";

/// Recipient of a durable Wake.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeRecipient {
    Mind,
    Drone,
}

/// Closed V1 set of Wake kinds.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeKind {
    DroneReport,
    DroneFailed,
    DroneCancelled,
    DroneCard,
    CardAnswered,
    CardReplied,
}

/// Delivery status of a durable Wake.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeStatus {
    Pending,
    Delivered,
    Acknowledged,
}

/// Typed payload of a `card_answered` Wake.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardAnsweredWakePayload {
    pub card_id: EntityId,
    pub revision_id: EntityId,
    pub action_id: String,
    pub resolution_id: EntityId,
    pub answers: Vec<CardAnswer>,
    pub result: CardResolutionResult,
}

/// Typed payload of a `card_replied` Wake.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardRepliedWakePayload {
    pub card_id: EntityId,
    pub message_id: EntityId,
    pub author: CardAuthor,
}

/// Typed payload of a Wake.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum WakePayload {
    CardAnswered(CardAnsweredWakePayload),
    CardReplied(CardRepliedWakePayload),
}

/// Durable typed wake inbox row.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Wake {
    pub id: EntityId,
    pub recipient: WakeRecipient,
    pub kind: WakeKind,
    pub payload: WakePayload,
    pub refs: EventRefs,
    pub status: WakeStatus,
    pub batch_id: Option<EntityId>,
    pub created_at: Timestamp,
    pub delivered_at: Option<Timestamp>,
    pub acknowledged_at: Option<Timestamp>,
}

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

/// Strict evidence picture schema for authoring input.
///
/// Authoring-only, not a wire type: unknown fields are refused at the parse
/// boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CardPictureAuthoring {
    pub artifact_id: EntityId,
    pub caption: String,
    pub alt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_new: Option<bool>,
}

/// Strict evidence pictures schema for authoring input.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CardPicturesAuthoring {
    #[serde(default)]
    pub before: Vec<CardPictureAuthoring>,
    #[serde(default)]
    pub after: Vec<CardPictureAuthoring>,
}

/// Strict evidence check row schema for authoring input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CardCheckAuthoring {
    pub name: String,
    pub status: CheckStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_artifact_id: Option<EntityId>,
}

/// Strict evidence bundle schema for authoring input.
///
/// Authoring-only, not a wire type: unknown fields are refused at the parse
/// boundary and the four narrative texts are required when evidence is
/// present (ADR 0006).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CardEvidenceAuthoring {
    pub what_changed: String,
    pub verified: String,
    pub risk: String,
    pub not_done: String,
    #[serde(default)]
    pub pictures: CardPicturesAuthoring,
    #[serde(default)]
    pub checks: Vec<CardCheckAuthoring>,
}

/// Strict host-tool input schema for `emit_card` (ADR 0007).
///
/// Authoring-only, not a wire type: unknown fields, including caller-supplied
/// `author` or `kind` flags, are refused at the parse boundary. Core owns
/// semantic validation (bounds, duplicate action ids, default count, author
/// effect gate, drone scope, evidence bounds, and the checks author gate)
/// and stamps the author, ids, and timestamps.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<CardEvidenceAuthoring>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ACTIVITY_VISIBLE_EVENT_TYPES, ActorKind, Command, CommandResult, Event, EventPayload,
    };

    #[test]
    fn card_replied_and_read_payloads_are_compact() {
        let replied = EventPayload::from_card_replied("card-id", "message-id", CardStatus::Open);
        assert_eq!(replied.fields.len(), 3);
        assert_eq!(
            serde_json::to_value(&replied).expect("replied payload encodes"),
            serde_json::json!({
                "cardId": "card-id",
                "messageId": "message-id",
                "status": "open",
            })
        );
        let replied_object = serde_json::to_value(&replied)
            .expect("replied payload encodes")
            .as_object()
            .expect("payload is an object")
            .clone();
        for forbidden in ["body", "author", "evidence", "title"] {
            assert!(
                !replied_object.contains_key(forbidden),
                "card_replied payload must not carry {forbidden}"
            );
        }

        let read = EventPayload::from_card_read("card-id", CardStatus::Answered);
        assert_eq!(read.fields.len(), 2);
        assert_eq!(
            serde_json::to_value(&read).expect("read payload encodes"),
            serde_json::json!({ "cardId": "card-id", "status": "answered" })
        );
        let read_object = serde_json::to_value(&read)
            .expect("read payload encodes")
            .as_object()
            .expect("payload is an object")
            .clone();
        for forbidden in ["body", "author", "evidence", "messageId"] {
            assert!(
                !read_object.contains_key(forbidden),
                "card_read payload must not carry {forbidden}"
            );
        }
    }

    #[test]
    fn reply_and_read_command_and_result_tags_match_contract() {
        let reply = ReplyToCard {
            card_id: "card-id".to_string(),
            body: "hello".to_string(),
        };
        assert_eq!(
            serde_json::to_value(Command::ReplyToCard(reply)).expect("reply command encodes"),
            serde_json::json!({
                "type": "reply_to_card",
                "content": { "cardId": "card-id", "body": "hello" },
            })
        );
        assert_eq!(
            serde_json::to_value(CommandResult::CardReplied(CardReplied {
                card_id: "card-id".to_string(),
                message_id: "message-id".to_string(),
            }))
            .expect("reply result encodes"),
            serde_json::json!({
                "type": "card_replied",
                "content": { "cardId": "card-id", "messageId": "message-id" },
            })
        );

        let mark_read = MarkCardRead {
            card_id: "card-id".to_string(),
        };
        assert_eq!(
            serde_json::to_value(Command::MarkCardRead(mark_read)).expect("read command encodes"),
            serde_json::json!({
                "type": "mark_card_read",
                "content": { "cardId": "card-id" },
            })
        );
        assert_eq!(
            serde_json::to_value(CommandResult::CardRead(CardRead {
                card_id: "card-id".to_string(),
            }))
            .expect("read result encodes"),
            serde_json::json!({
                "type": "card_read",
                "content": { "cardId": "card-id" },
            })
        );
    }

    #[test]
    fn card_replied_and_read_event_wire_shapes_round_trip() {
        let replied = CardRepliedEvent {
            seq: Sequence::from(9u32),
            event_type: EVENT_CARD_REPLIED.to_string(),
            actor: EventActor {
                kind: ActorKind::Host,
            },
            created_at: "2026-12-16T16:52:20.617Z".to_string(),
            refs: EventRefs {
                card_id: Some("card-id".to_string()),
                ..Default::default()
            },
            payload: CardRepliedPayload {
                card_id: "card-id".to_string(),
                message_id: "message-id".to_string(),
                status: CardStatus::Open,
            },
        };
        let value = serde_json::to_value(&replied).expect("replied event encodes");
        assert_eq!(value["type"], "card_replied");
        assert_eq!(
            value["payload"],
            serde_json::json!({
                "cardId": "card-id",
                "messageId": "message-id",
                "status": "open",
            })
        );
        assert_eq!(
            serde_json::from_value::<CardRepliedEvent>(value).expect("replied event decodes"),
            replied
        );

        let read = CardReadEvent {
            seq: Sequence::from(10u32),
            event_type: EVENT_CARD_READ.to_string(),
            actor: EventActor {
                kind: ActorKind::Host,
            },
            created_at: "2026-12-16T16:53:20.617Z".to_string(),
            refs: EventRefs {
                card_id: Some("card-id".to_string()),
                ..Default::default()
            },
            payload: CardReadPayload {
                card_id: "card-id".to_string(),
                status: CardStatus::Open,
            },
        };
        let value = serde_json::to_value(&read).expect("read event encodes");
        assert_eq!(value["type"], "card_read");
        assert_eq!(
            value["payload"],
            serde_json::json!({ "cardId": "card-id", "status": "open" })
        );
        assert_eq!(
            serde_json::from_value::<CardReadEvent>(value).expect("read event decodes"),
            read
        );
    }

    #[test]
    fn wake_payload_card_replied_round_trips() {
        let wake = WakePayload::CardReplied(CardRepliedWakePayload {
            card_id: "card-id".to_string(),
            message_id: "message-id".to_string(),
            author: CardAuthor::Host,
        });
        assert_eq!(
            serde_json::to_value(&wake).expect("wake payload encodes"),
            serde_json::json!({
                "type": "card_replied",
                "content": {
                    "cardId": "card-id",
                    "messageId": "message-id",
                    "author": "host",
                },
            })
        );
    }

    #[test]
    fn unknown_event_types_decode_without_crashing() {
        let event: Event = serde_json::from_value(serde_json::json!({
            "seq": 11,
            "type": "future_event",
            "actor": { "kind": "host" },
            "createdAt": "2026-12-16T16:54:20.617Z",
            "refs": { "cardId": "card-id" },
            "payload": { "futureField": 1 },
        }))
        .expect("unknown event type decodes as a generic event");
        assert_eq!(event.event_type, "future_event");
        assert_eq!(
            event.payload.fields.get("futureField"),
            Some(&serde_json::json!(1))
        );
        assert!(
            !ACTIVITY_VISIBLE_EVENT_TYPES.contains(&event.event_type.as_str()),
            "unknown event types are not Activity-visible"
        );
    }

    #[test]
    fn withdraw_command_and_result_round_trip() {
        let withdraw = WithdrawCard {
            card_id: "card-id".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&withdraw).expect("withdraw encodes"),
            serde_json::json!({ "cardId": "card-id" })
        );
        assert_eq!(
            serde_json::from_value::<WithdrawCard>(serde_json::json!({ "cardId": "card-id" }))
                .expect("withdraw decodes"),
            withdraw
        );
        assert_eq!(
            serde_json::to_value(Command::WithdrawCard(withdraw.clone()))
                .expect("withdraw command encodes"),
            serde_json::json!({ "type": "withdraw_card", "content": { "cardId": "card-id" } })
        );
        assert_eq!(
            serde_json::to_value(CommandResult::CardWithdrawn(CardWithdrawn {
                card_id: "card-id".to_string(),
            }))
            .expect("withdraw result encodes"),
            serde_json::json!({ "type": "card_withdrawn", "content": { "cardId": "card-id" } })
        );
    }

    #[test]
    fn revised_and_withdrawn_event_wire_shapes_round_trip() {
        let revised = CardRevisedEvent {
            seq: Sequence::from(7u32),
            event_type: EVENT_CARD_REVISED.to_string(),
            actor: EventActor {
                kind: ActorKind::Mind,
            },
            created_at: "2026-12-16T16:50:20.617Z".to_string(),
            refs: EventRefs {
                card_id: Some("card-id".to_string()),
                ..Default::default()
            },
            payload: CardRevisedPayload {
                card_id: "card-id".to_string(),
                revision_id: "revision-id".to_string(),
                title: "Revised".to_string(),
                status: CardStatus::Open,
            },
        };
        let value = serde_json::to_value(&revised).expect("revised event encodes");
        assert_eq!(value["type"], "card_revised");
        assert_eq!(
            value["payload"],
            serde_json::json!({
                "cardId": "card-id",
                "revisionId": "revision-id",
                "title": "Revised",
                "status": "open",
            })
        );
        assert_eq!(
            serde_json::from_value::<CardRevisedEvent>(value).expect("revised event decodes"),
            revised
        );

        let withdrawn = CardWithdrawnEvent {
            seq: Sequence::from(8u32),
            event_type: EVENT_CARD_WITHDRAWN.to_string(),
            actor: EventActor {
                kind: ActorKind::Host,
            },
            created_at: "2026-12-16T16:51:20.617Z".to_string(),
            refs: EventRefs {
                card_id: Some("card-id".to_string()),
                ..Default::default()
            },
            payload: CardWithdrawnPayload {
                card_id: "card-id".to_string(),
                revision_id: "revision-id".to_string(),
                title: "Withdrawn".to_string(),
                status: CardStatus::Withdrawn,
            },
        };
        let value = serde_json::to_value(&withdrawn).expect("withdrawn event encodes");
        assert_eq!(value["type"], "card_withdrawn");
        assert_eq!(
            value["payload"],
            serde_json::json!({
                "cardId": "card-id",
                "revisionId": "revision-id",
                "title": "Withdrawn",
                "status": "withdrawn",
            })
        );
        assert_eq!(
            serde_json::from_value::<CardWithdrawnEvent>(value).expect("withdrawn event decodes"),
            withdrawn
        );
    }
}
