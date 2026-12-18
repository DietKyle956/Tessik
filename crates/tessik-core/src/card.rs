//! Card authoring validation, identifier generation, and `emit_card`.
//!
//! Authoring input is strict at the parse boundary and validated again by
//! [`emit_card`] before persistence. Cards have one shape: non-empty actions
//! make a decision and an empty action list makes a note (ADR 0006). The
//! author is stamped from [`CardAuthorScope`], never supplied by the caller.

use std::collections::BTreeSet;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tessik_contract::{
    ActorKind, CARD_ACTION_LABEL_MAX_CHARS, CARD_ACTIONS_MAX, CARD_BODY_MAX_BYTES,
    CARD_TITLE_MAX_CHARS, CardAction, CardActionAuthoring, CardAuthor, CardAuthoring,
    CardCreatedPayload, CardStatus, EntityId, EventActor, EventRefs, Sequence as U53,
};
use uuid::Uuid;

const AUTHORING_TOP_LEVEL_FIELDS: &[&str] = &[
    "projectId",
    "taskId",
    "droneId",
    "sessionId",
    "title",
    "body",
    "actions",
];

const AUTHORING_ACTION_FIELDS: &[&str] =
    &["id", "label", "default", "danger", "declines", "effect"];

const AUTHORING_EFFECT_FIELDS: &[&str] = &["type"];

/// Host-stamped author scope for a Card authoring operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardAuthorScope {
    Host,
    Mind,
    Drone {
        task_id: EntityId,
        drone_id: EntityId,
    },
}

impl CardAuthorScope {
    /// Author stamped onto the emitted Card.
    pub fn author(&self) -> CardAuthor {
        match self {
            CardAuthorScope::Host => CardAuthor::Host,
            CardAuthorScope::Mind => CardAuthor::Mind,
            CardAuthorScope::Drone { .. } => CardAuthor::Drone,
        }
    }
}

/// Deterministic Card and first-revision identifiers supplied by the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardIds {
    pub card_id: EntityId,
    pub revision_id: EntityId,
}

/// Generate a new Card identifier as a UUIDv7 string.
pub fn new_card_id() -> EntityId {
    Uuid::now_v7().to_string()
}

/// Generate a new Card revision identifier as a UUIDv7 string.
pub fn new_card_revision_id() -> EntityId {
    Uuid::now_v7().to_string()
}

/// Generate a fresh Card id and first-revision id pair.
pub fn new_card_ids() -> CardIds {
    CardIds {
        card_id: new_card_id(),
        revision_id: new_card_revision_id(),
    }
}

/// Card metadata to persist in the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCard {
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
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Immutable first body revision to persist in the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCardRevision {
    pub revision_id: EntityId,
    pub card_id: EntityId,
    pub body: String,
    pub sha256: String,
    pub revision_number: U53,
    pub created_at_ms: i64,
}

/// Validated Card creation outputs for the store and event writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmittedCard {
    pub card: NewCard,
    pub revision: NewCardRevision,
    pub created_payload: CardCreatedPayload,
}

impl EmittedCard {
    /// Event actor matching the stamped Card author.
    pub fn event_actor(&self) -> EventActor {
        let kind = match self.card.author {
            CardAuthor::Host => ActorKind::Host,
            CardAuthor::Mind => ActorKind::Mind,
            CardAuthor::Drone => ActorKind::Drone,
        };
        EventActor { kind }
    }

    /// Event references covering every scope id and the Card id.
    pub fn event_refs(&self) -> EventRefs {
        EventRefs {
            project_id: self.card.project_id.clone(),
            task_id: self.card.task_id.clone(),
            drone_id: self.card.drone_id.clone(),
            card_id: Some(self.card.id.clone()),
            session_id: self.card.session_id.clone(),
        }
    }

    /// Compact `card_created` payload for the durable event.
    pub fn event_payload(&self) -> CardCreatedPayload {
        self.created_payload.clone()
    }
}

/// Validation failure for Card authoring, parsing, or emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardValidationError {
    /// The authoring JSON contained a field outside the strict schema.
    UnknownAuthoringField,
    /// A required authoring field was absent.
    MissingAuthoringField,
    /// The authoring JSON was malformed or had wrong JSON types.
    MalformedAuthoring,
    /// The action effect kind is not one of the defined effects.
    UnknownEffectKind,
    /// The Card title was empty or whitespace-only.
    EmptyTitle,
    /// The Card title exceeded the character limit.
    TitleTooLong,
    /// The Card body exceeded the byte limit.
    BodyTooLong,
    /// An action id was empty or whitespace-only.
    EmptyActionId,
    /// Two actions on the same Card shared an id.
    DuplicateActionId,
    /// An action label was empty or whitespace-only.
    EmptyLabel,
    /// An action label exceeded the character limit.
    LabelTooLong,
    /// An action label contained control characters or newlines.
    InvalidLabelText,
    /// The Card carried more actions than allowed.
    TooManyActions,
    /// A decision Card did not carry exactly one default action.
    InvalidDefaultCount,
    /// A non-host author declared an effect-bearing action.
    EffectNotAllowedForAuthor,
    /// A scope reference was not a structurally valid entity id.
    InvalidScopeReference,
    /// A Drone-authored Card did not match its Task and Drone scope.
    InvalidDroneScope,
    /// The creation timestamp was negative.
    InvalidTimestamp,
    /// The Card or revision id was not a structurally valid UUID.
    InvalidIds,
}

impl CardValidationError {
    /// Stable sanitized message for this validation failure.
    pub fn message(self) -> &'static str {
        match self {
            CardValidationError::UnknownAuthoringField => {
                "authoring input contains an unknown field"
            }
            CardValidationError::MissingAuthoringField => {
                "authoring input is missing a required field"
            }
            CardValidationError::MalformedAuthoring => "authoring input is malformed",
            CardValidationError::UnknownEffectKind => "card action effect kind is not supported",
            CardValidationError::EmptyTitle => "card title must not be empty",
            CardValidationError::TitleTooLong => "card title is too long",
            CardValidationError::BodyTooLong => "card body is too long",
            CardValidationError::EmptyActionId => "card action id must not be empty",
            CardValidationError::DuplicateActionId => "card action ids must be unique",
            CardValidationError::EmptyLabel => "card action label must not be empty",
            CardValidationError::LabelTooLong => "card action label is too long",
            CardValidationError::InvalidLabelText => {
                "card action label must not contain control characters"
            }
            CardValidationError::TooManyActions => "card has too many actions",
            CardValidationError::InvalidDefaultCount => {
                "decision card must have exactly one default action"
            }
            CardValidationError::EffectNotAllowedForAuthor => {
                "only host-authored cards may declare action effects"
            }
            CardValidationError::InvalidScopeReference => "card scope reference is invalid",
            CardValidationError::InvalidDroneScope => {
                "drone-authored card must match the drone task and drone scope"
            }
            CardValidationError::InvalidTimestamp => "card timestamp must not be negative",
            CardValidationError::InvalidIds => "card ids must be valid UUIDs",
        }
    }
}

impl std::fmt::Display for CardValidationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for CardValidationError {}

/// Parse and strictly validate authoring JSON.
///
/// Unlike wire Card decoding, unknown top-level, action, and effect fields are
/// refused, as are unknown effect kinds. Semantic bounds and author gates are
/// enforced by [`emit_card`].
pub fn parse_card_authoring_json(json: &str) -> Result<CardAuthoring, CardValidationError> {
    let value: Value =
        serde_json::from_str(json).map_err(|_| CardValidationError::MalformedAuthoring)?;
    let object = value
        .as_object()
        .ok_or(CardValidationError::MalformedAuthoring)?;
    reject_unknown_fields(object, AUTHORING_TOP_LEVEL_FIELDS)?;
    if !object.contains_key("title") || !object.contains_key("body") {
        return Err(CardValidationError::MissingAuthoringField);
    }

    if let Some(actions) = object.get("actions") {
        let actions = actions
            .as_array()
            .ok_or(CardValidationError::MalformedAuthoring)?;
        for action in actions {
            validate_action_authoring_value(action)?;
        }
    }

    deserialize_strict(value)
}

fn validate_action_authoring_value(action: &Value) -> Result<(), CardValidationError> {
    let object = action
        .as_object()
        .ok_or(CardValidationError::MalformedAuthoring)?;
    reject_unknown_fields(object, AUTHORING_ACTION_FIELDS)?;
    if !object.contains_key("id") || !object.contains_key("label") {
        return Err(CardValidationError::MissingAuthoringField);
    }

    if let Some(effect) = object.get("effect") {
        if effect.is_null() {
            return Ok(());
        }
        let effect = effect
            .as_object()
            .ok_or(CardValidationError::MalformedAuthoring)?;
        reject_unknown_fields(effect, AUTHORING_EFFECT_FIELDS)?;
        let effect_type = effect
            .get("type")
            .ok_or(CardValidationError::MissingAuthoringField)?
            .as_str()
            .ok_or(CardValidationError::MalformedAuthoring)?;
        if !matches!(
            effect_type,
            "open_provider_settings" | "retry_turn" | "use_other_provider" | "start_new_session"
        ) {
            return Err(CardValidationError::UnknownEffectKind);
        }
    }
    Ok(())
}

fn reject_unknown_fields(
    object: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), CardValidationError> {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(CardValidationError::UnknownAuthoringField);
        }
    }
    Ok(())
}

fn deserialize_strict<T: DeserializeOwned>(value: Value) -> Result<T, CardValidationError> {
    serde_json::from_value(value).map_err(|_| CardValidationError::MalformedAuthoring)
}

/// Validate authoring and emit a new open Card with its immutable first
/// revision and compact `card_created` payload.
pub fn emit_card(
    author: &CardAuthorScope,
    authoring: &CardAuthoring,
    ids: CardIds,
    created_at_ms: i64,
) -> Result<EmittedCard, CardValidationError> {
    if !is_valid_entity_id(&ids.card_id) || !is_valid_entity_id(&ids.revision_id) {
        return Err(CardValidationError::InvalidIds);
    }
    if created_at_ms < 0 {
        return Err(CardValidationError::InvalidTimestamp);
    }

    validate_scope_reference(authoring.project_id.as_deref())?;
    validate_scope_reference(authoring.task_id.as_deref())?;
    validate_scope_reference(authoring.drone_id.as_deref())?;
    validate_scope_reference(authoring.session_id.as_deref())?;
    if let CardAuthorScope::Drone { task_id, drone_id } = author {
        if !is_valid_entity_id(task_id) || !is_valid_entity_id(drone_id) {
            return Err(CardValidationError::InvalidScopeReference);
        }
        let matches_scope = authoring.task_id.as_deref() == Some(task_id.as_str())
            && authoring.drone_id.as_deref() == Some(drone_id.as_str());
        if !matches_scope {
            return Err(CardValidationError::InvalidDroneScope);
        }
    }

    if authoring.title.trim().is_empty() {
        return Err(CardValidationError::EmptyTitle);
    }
    if authoring.title.chars().count() > CARD_TITLE_MAX_CHARS {
        return Err(CardValidationError::TitleTooLong);
    }
    if authoring.body.len() > CARD_BODY_MAX_BYTES {
        return Err(CardValidationError::BodyTooLong);
    }
    if authoring.actions.len() > CARD_ACTIONS_MAX {
        return Err(CardValidationError::TooManyActions);
    }

    let stamped_author = author.author();
    let mut seen_action_ids = BTreeSet::new();
    let mut default_count = 0usize;
    let mut actions = Vec::with_capacity(authoring.actions.len());
    for action in &authoring.actions {
        validate_action(
            action,
            stamped_author,
            &mut seen_action_ids,
            &mut default_count,
        )?;
        actions.push(CardAction {
            id: action.id.clone(),
            label: action.label.clone(),
            default: action.default,
            danger: action.danger,
            declines: action.declines,
            effect: action.effect,
        });
    }
    if !actions.is_empty() && default_count != 1 {
        return Err(CardValidationError::InvalidDefaultCount);
    }

    let sha256 = sha256_hex(&authoring.body);
    let revision_number = U53::from(1u32);
    let title = authoring.title.clone();
    let created_payload = CardCreatedPayload {
        card_id: ids.card_id.clone(),
        revision_id: ids.revision_id.clone(),
        title: title.clone(),
        status: CardStatus::Open,
    };
    let card = NewCard {
        id: ids.card_id.clone(),
        project_id: authoring.project_id.clone(),
        task_id: authoring.task_id.clone(),
        drone_id: authoring.drone_id.clone(),
        session_id: authoring.session_id.clone(),
        author: stamped_author,
        title,
        status: CardStatus::Open,
        current_revision_id: ids.revision_id.clone(),
        actions,
        created_at_ms,
        updated_at_ms: created_at_ms,
    };
    let revision = NewCardRevision {
        revision_id: ids.revision_id,
        card_id: ids.card_id,
        body: authoring.body.clone(),
        sha256,
        revision_number,
        created_at_ms,
    };
    Ok(EmittedCard {
        card,
        revision,
        created_payload,
    })
}

fn validate_action(
    action: &CardActionAuthoring,
    author: CardAuthor,
    seen_action_ids: &mut BTreeSet<String>,
    default_count: &mut usize,
) -> Result<(), CardValidationError> {
    if action.id.trim().is_empty() {
        return Err(CardValidationError::EmptyActionId);
    }
    if !seen_action_ids.insert(action.id.clone()) {
        return Err(CardValidationError::DuplicateActionId);
    }
    if action.label.trim().is_empty() {
        return Err(CardValidationError::EmptyLabel);
    }
    if action.label.chars().count() > CARD_ACTION_LABEL_MAX_CHARS {
        return Err(CardValidationError::LabelTooLong);
    }
    // Labels are bounded plain text; control characters and newlines are
    // refused while ordinary Unicode text stays valid.
    if action.label.chars().any(char::is_control) {
        return Err(CardValidationError::InvalidLabelText);
    }
    if action.default == Some(true) {
        *default_count += 1;
    }
    if action.effect.is_some() && author != CardAuthor::Host {
        return Err(CardValidationError::EffectNotAllowedForAuthor);
    }
    Ok(())
}

fn validate_scope_reference(value: Option<&str>) -> Result<(), CardValidationError> {
    match value {
        Some(id) if !is_valid_entity_id(id) => Err(CardValidationError::InvalidScopeReference),
        _ => Ok(()),
    }
}

fn is_valid_entity_id(value: &str) -> bool {
    !value.is_empty() && Uuid::parse_str(value).is_ok()
}

fn sha256_hex(body: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(body.as_bytes());
    let mut encoded = String::with_capacity(digest.len() * 2);
    for byte in digest {
        encoded.push(HEX[usize::from(byte >> 4)] as char);
        encoded.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    encoded
}

/// Parse strict authoring JSON and emit the validated Card in one step.
pub fn emit_card_from_json(
    author: &CardAuthorScope,
    json: &str,
    ids: CardIds,
    created_at_ms: i64,
) -> Result<EmittedCard, CardValidationError> {
    let authoring = parse_card_authoring_json(json)?;
    emit_card(author, &authoring, ids, created_at_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex("hello"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn card_validation_messages_are_stable_and_displayed() {
        let error = CardValidationError::UnknownAuthoringField;
        assert_eq!(error.message(), "authoring input contains an unknown field");
        assert_eq!(error.to_string(), error.message());
        let as_error: &dyn std::error::Error = &error;
        assert_eq!(as_error.to_string(), error.message());
    }
}
