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
    ActorKind, BRIDGE_CONTROL_NAME_MAX_BYTES, CARD_ACTION_LABEL_MAX_CHARS, CARD_ACTIONS_MAX,
    CARD_BRIDGE_VALUE_MAX_BYTES, CARD_CHECKS_MAX, CARD_EFFECT_ERROR_MAX_BYTES,
    CARD_EVIDENCE_TEXT_MAX_BYTES, CARD_MESSAGE_BODY_MAX_BYTES, CARD_PICTURES_MAX,
    CARD_QUESTIONS_MAX, CARD_TITLE_MAX_CHARS, CardAction, CardActionAuthoring, CardAnswer,
    CardAuthor, CardAuthoring, CardCheck, CardCreatedPayload, CardEffect, CardEvidence,
    CardEvidenceAuthoring, CardPicture, CardPictureAuthoring, CardPictures, CardResolutionResult,
    CardStatus, CheckFact, EntityId, EventActor, EventRefs, ModelRole, Provider, Sequence as U53,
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
    "evidence",
];

const AUTHORING_ACTION_FIELDS: &[&str] =
    &["id", "label", "default", "danger", "declines", "effect"];

const AUTHORING_EFFECT_FIELDS: &[&str] = &["type", "content"];

const AUTHORING_OPEN_PROVIDER_SETTINGS_FIELDS: &[&str] = &["provider"];

const AUTHORING_RETRY_TURN_FIELDS: &[&str] = &["cutoffId"];

const AUTHORING_USE_OTHER_PROVIDER_FIELDS: &[&str] = &["targetRole", "provider", "cutoffId"];

const AUTHORING_START_NEW_SESSION_FIELDS: &[&str] = &["cutoffId"];

const AUTHORING_EVIDENCE_FIELDS: &[&str] = &[
    "whatChanged",
    "verified",
    "risk",
    "notDone",
    "pictures",
    "checks",
];

const AUTHORING_PICTURES_FIELDS: &[&str] = &["before", "after"];

const AUTHORING_PICTURE_FIELDS: &[&str] = &["artifactId", "caption", "alt", "isNew"];

const AUTHORING_CHECK_FIELDS: &[&str] = &["name", "status", "summary", "logArtifactId"];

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

/// Generate a new Card thread message identifier as a UUIDv7 string.
pub fn new_card_message_id() -> EntityId {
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
    pub evidence: Option<CardEvidence>,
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
            repo_id: None,
        }
    }

    /// Compact `card_created` payload for the durable event.
    pub fn event_payload(&self) -> CardCreatedPayload {
        self.created_payload.clone()
    }
}

/// Validate one Card thread message body.
///
/// Emptiness checks trim only for whitespace detection and the size bound
/// counts UTF-8 bytes; valid bodies are preserved verbatim by the caller.
pub fn validate_card_message_body(body: &str) -> Result<(), CardValidationError> {
    if body.trim().is_empty() {
        return Err(CardValidationError::EmptyCardMessageBody);
    }
    if body.len() > CARD_MESSAGE_BODY_MAX_BYTES {
        return Err(CardValidationError::CardMessageBodyTooLong);
    }
    Ok(())
}

/// Derive unread state from the Card's stored read timestamp.
pub fn is_card_unread(read_at_ms: Option<i64>) -> bool {
    read_at_ms.is_none()
}

/// Validation failure for Card authoring, revision, withdrawal, parsing, or
/// emission.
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
    /// The Card body referenced media outside the inline raster image allowlist.
    BodyMediaNotAllowed,
    /// The Card body referenced an external media or resource.
    ExternalBodyReference,
    /// The Card body carried more inline scripts than allowed.
    TooManyBodyScripts,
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
    /// The Card was already answered or withdrawn.
    CardNotOpen,
    /// The actor is not the author of the Card.
    NotCardAuthor,
    /// A required evidence text field was empty or whitespace-only.
    EmptyEvidenceText,
    /// An evidence text field exceeded the byte limit.
    EvidenceTextTooLong,
    /// A picture caption was empty or whitespace-only.
    EmptyPictureCaption,
    /// A picture caption exceeded the byte limit.
    PictureCaptionTooLong,
    /// A picture alt text was empty or whitespace-only.
    EmptyPictureAlt,
    /// A picture alt text exceeded the byte limit.
    PictureAltTooLong,
    /// The Card carried more evidence pictures than allowed.
    TooManyPictures,
    /// A before picture declared `isNew`.
    IsNewOnBeforePicture,
    /// The Card carried more evidence check rows than allowed.
    TooManyChecks,
    /// A check row name was empty or whitespace-only.
    EmptyCheckName,
    /// A check row name exceeded the byte limit.
    CheckNameTooLong,
    /// A check row summary exceeded the byte limit.
    CheckSummaryTooLong,
    /// A picture artifact id was not a structurally valid entity id.
    InvalidArtifactId,
    /// A check log artifact id was not a structurally valid entity id.
    InvalidLogArtifactId,
    /// A Card action effect cutoff id was not a structurally valid entity id.
    InvalidEffectCutoffId,
    /// A non-host author supplied evidence check rows.
    ChecksNotAllowedForAuthor,
    /// A check status string was not one of the defined statuses.
    UnknownCheckStatus,
    /// A check fact id or reference was not a structurally valid entity id.
    InvalidCheckFactId,
    /// A check fact commit SHA was empty.
    EmptyCommitSha,
    /// A Card thread message body was empty or whitespace-only.
    EmptyCardMessageBody,
    /// A Card thread message body exceeded the byte limit.
    CardMessageBodyTooLong,
    /// An agent Card reply was attempted with a non-agent author scope.
    AgentAuthorRequired,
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
            CardValidationError::BodyMediaNotAllowed => "card body media is not allowed",
            CardValidationError::ExternalBodyReference => {
                "card body must not reference external media or resources"
            }
            CardValidationError::TooManyBodyScripts => "card body has too many inline scripts",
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
            CardValidationError::CardNotOpen => "card is not open",
            CardValidationError::NotCardAuthor => "actor is not the card author",
            CardValidationError::EmptyEvidenceText => "card evidence text must not be empty",
            CardValidationError::EvidenceTextTooLong => "card evidence text is too long",
            CardValidationError::EmptyPictureCaption => {
                "card evidence picture caption must not be empty"
            }
            CardValidationError::PictureCaptionTooLong => {
                "card evidence picture caption is too long"
            }
            CardValidationError::EmptyPictureAlt => {
                "card evidence picture alt text must not be empty"
            }
            CardValidationError::PictureAltTooLong => "card evidence picture alt text is too long",
            CardValidationError::TooManyPictures => "card has too many evidence pictures",
            CardValidationError::IsNewOnBeforePicture => {
                "card evidence isNew is allowed only on after pictures"
            }
            CardValidationError::TooManyChecks => "card has too many evidence checks",
            CardValidationError::EmptyCheckName => "card evidence check name must not be empty",
            CardValidationError::CheckNameTooLong => "card evidence check name is too long",
            CardValidationError::CheckSummaryTooLong => "card evidence check summary is too long",
            CardValidationError::InvalidArtifactId => "card evidence artifact id is invalid",
            CardValidationError::InvalidLogArtifactId => {
                "card evidence check log artifact id is invalid"
            }
            CardValidationError::InvalidEffectCutoffId => {
                "card action effect cutoff id must be a valid UUID"
            }
            CardValidationError::ChecksNotAllowedForAuthor => {
                "only host-authored cards may declare evidence checks"
            }
            CardValidationError::UnknownCheckStatus => "card check status is not supported",
            CardValidationError::InvalidCheckFactId => "check fact id must be a valid UUID",
            CardValidationError::EmptyCommitSha => "check fact commit SHA must not be empty",
            CardValidationError::EmptyCardMessageBody => "card message body must not be empty",
            CardValidationError::CardMessageBodyTooLong => "card message body is too long",
            CardValidationError::AgentAuthorRequired => {
                "card replies by an agent require a mind or drone author"
            }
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

    if let Some(evidence) = object.get("evidence")
        && !evidence.is_null()
    {
        validate_evidence_authoring_value(evidence)?;
    }

    deserialize_strict(value)
}

fn validate_evidence_authoring_value(evidence: &Value) -> Result<(), CardValidationError> {
    let object = evidence
        .as_object()
        .ok_or(CardValidationError::MalformedAuthoring)?;
    reject_unknown_fields(object, AUTHORING_EVIDENCE_FIELDS)?;
    for required in ["whatChanged", "verified", "risk", "notDone"] {
        if !object.contains_key(required) {
            return Err(CardValidationError::MissingAuthoringField);
        }
    }

    if let Some(pictures) = object.get("pictures") {
        validate_pictures_authoring_value(pictures)?;
    }

    if let Some(checks) = object.get("checks") {
        let checks = checks
            .as_array()
            .ok_or(CardValidationError::MalformedAuthoring)?;
        for check in checks {
            let check_object = check
                .as_object()
                .ok_or(CardValidationError::MalformedAuthoring)?;
            reject_unknown_fields(check_object, AUTHORING_CHECK_FIELDS)?;
            if !check_object.contains_key("name") || !check_object.contains_key("status") {
                return Err(CardValidationError::MissingAuthoringField);
            }
            let status = check_object
                .get("status")
                .ok_or(CardValidationError::MissingAuthoringField)?
                .as_str()
                .ok_or(CardValidationError::MalformedAuthoring)?;
            if !matches!(
                status,
                "passed" | "failed" | "skipped" | "running" | "unknown"
            ) {
                return Err(CardValidationError::UnknownCheckStatus);
            }
        }
    }

    Ok(())
}

fn validate_pictures_authoring_value(pictures: &Value) -> Result<(), CardValidationError> {
    let object = pictures
        .as_object()
        .ok_or(CardValidationError::MalformedAuthoring)?;
    reject_unknown_fields(object, AUTHORING_PICTURES_FIELDS)?;
    for list_key in ["before", "after"] {
        if let Some(list) = object.get(list_key) {
            let pictures = list
                .as_array()
                .ok_or(CardValidationError::MalformedAuthoring)?;
            for picture in pictures {
                let picture_object = picture
                    .as_object()
                    .ok_or(CardValidationError::MalformedAuthoring)?;
                reject_unknown_fields(picture_object, AUTHORING_PICTURE_FIELDS)?;
                if !picture_object.contains_key("artifactId")
                    || !picture_object.contains_key("caption")
                    || !picture_object.contains_key("alt")
                {
                    return Err(CardValidationError::MissingAuthoringField);
                }
            }
        }
    }
    Ok(())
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
        validate_effect_authoring_value(effect)?;
    }
    Ok(())
}

fn validate_effect_authoring_value(effect: &Value) -> Result<(), CardValidationError> {
    let object = effect
        .as_object()
        .ok_or(CardValidationError::MalformedAuthoring)?;
    reject_unknown_fields(object, AUTHORING_EFFECT_FIELDS)?;
    let effect_type = object
        .get("type")
        .ok_or(CardValidationError::MissingAuthoringField)?
        .as_str()
        .ok_or(CardValidationError::MalformedAuthoring)?;
    match effect_type {
        "open_provider_settings" => {
            let content = effect_content(object, AUTHORING_OPEN_PROVIDER_SETTINGS_FIELDS)?;
            validate_provider_field(content, "provider")?;
            Ok(())
        }
        "retry_turn" => {
            let content = effect_content(object, AUTHORING_RETRY_TURN_FIELDS)?;
            validate_entity_id_field(content, "cutoffId", false)?;
            Ok(())
        }
        "use_other_provider" => {
            let content = effect_content(object, AUTHORING_USE_OTHER_PROVIDER_FIELDS)?;
            let role = required_string_field(content, "targetRole")?;
            if ModelRole::parse(role).is_none() {
                return Err(CardValidationError::MalformedAuthoring);
            }
            validate_provider_field(content, "provider")?;
            validate_entity_id_field(content, "cutoffId", true)?;
            Ok(())
        }
        "start_new_session" => {
            let content = effect_content(object, AUTHORING_START_NEW_SESSION_FIELDS)?;
            validate_entity_id_field(content, "cutoffId", false)?;
            Ok(())
        }
        _ => Err(CardValidationError::UnknownEffectKind),
    }
}

fn effect_content<'a>(
    effect: &'a Map<String, Value>,
    allowed: &[&str],
) -> Result<&'a Map<String, Value>, CardValidationError> {
    let content = effect
        .get("content")
        .ok_or(CardValidationError::MissingAuthoringField)?
        .as_object()
        .ok_or(CardValidationError::MalformedAuthoring)?;
    reject_unknown_fields(content, allowed)?;
    Ok(content)
}

fn required_string_field<'a>(
    object: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a str, CardValidationError> {
    object
        .get(key)
        .ok_or(CardValidationError::MissingAuthoringField)?
        .as_str()
        .ok_or(CardValidationError::MalformedAuthoring)
}

fn validate_provider_field(
    content: &Map<String, Value>,
    key: &str,
) -> Result<(), CardValidationError> {
    let provider = required_string_field(content, key)?;
    if Provider::parse(provider).is_none() {
        return Err(CardValidationError::MalformedAuthoring);
    }
    Ok(())
}

/// Validate an authoring entity id field such as `cutoffId`.
///
/// The key must stay present. When `allow_null` is true an explicit `null`
/// is accepted and selects the field's null behavior; today only the
/// `use_other_provider` effect allows it (the cutoff-free role override).
/// Any other value must be a structurally valid entity id.
fn validate_entity_id_field(
    content: &Map<String, Value>,
    key: &str,
    allow_null: bool,
) -> Result<(), CardValidationError> {
    let value = content
        .get(key)
        .ok_or(CardValidationError::MissingAuthoringField)?;
    if value.is_null() {
        if allow_null {
            return Ok(());
        }
        return Err(CardValidationError::MalformedAuthoring);
    }
    let value = value
        .as_str()
        .ok_or(CardValidationError::MalformedAuthoring)?;
    if !is_valid_entity_id(value) {
        return Err(CardValidationError::MalformedAuthoring);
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
    validate_drone_author_scope(
        author,
        authoring.task_id.as_deref(),
        authoring.drone_id.as_deref(),
    )?;

    validate_card_title(&authoring.title)?;
    crate::card_body::validate_card_body(&authoring.body)?;
    let stamped_author = author.author();
    let actions = validate_card_actions(stamped_author, &authoring.actions)?;
    let evidence = match &authoring.evidence {
        Some(evidence_authoring) => {
            let evidence = card_evidence_from_authoring(evidence_authoring);
            validate_card_evidence(&evidence, stamped_author)?;
            Some(evidence)
        }
        None => None,
    };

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
        evidence,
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

fn card_evidence_from_authoring(authoring: &CardEvidenceAuthoring) -> CardEvidence {
    CardEvidence {
        what_changed: authoring.what_changed.clone(),
        verified: authoring.verified.clone(),
        risk: authoring.risk.clone(),
        not_done: authoring.not_done.clone(),
        pictures: CardPictures {
            before: authoring
                .pictures
                .before
                .iter()
                .map(card_picture_from_authoring)
                .collect(),
            after: authoring
                .pictures
                .after
                .iter()
                .map(card_picture_from_authoring)
                .collect(),
        },
        checks: authoring
            .checks
            .iter()
            .map(|check| CardCheck {
                name: check.name.clone(),
                status: check.status,
                summary: check.summary.clone(),
                log_artifact_id: check.log_artifact_id.clone(),
            })
            .collect(),
    }
}

fn card_picture_from_authoring(picture: &CardPictureAuthoring) -> CardPicture {
    CardPicture {
        artifact_id: picture.artifact_id.clone(),
        caption: picture.caption.clone(),
        alt: picture.alt.clone(),
        is_new: picture.is_new,
    }
}

/// Validate Card evidence bounds and the checks author gate.
///
/// Evidence text is preserved verbatim; emptiness checks trim only for
/// whitespace detection and size checks count UTF-8 bytes.
pub fn validate_card_evidence(
    evidence: &CardEvidence,
    author: CardAuthor,
) -> Result<(), CardValidationError> {
    if author != CardAuthor::Host && !evidence.checks.is_empty() {
        return Err(CardValidationError::ChecksNotAllowedForAuthor);
    }
    for text in [
        &evidence.what_changed,
        &evidence.verified,
        &evidence.risk,
        &evidence.not_done,
    ] {
        if text.trim().is_empty() {
            return Err(CardValidationError::EmptyEvidenceText);
        }
        if text.len() > CARD_EVIDENCE_TEXT_MAX_BYTES {
            return Err(CardValidationError::EvidenceTextTooLong);
        }
    }
    validate_card_pictures(&evidence.pictures)?;
    validate_card_checks(&evidence.checks)?;
    Ok(())
}

fn validate_card_pictures(pictures: &CardPictures) -> Result<(), CardValidationError> {
    if pictures.before.len().saturating_add(pictures.after.len()) > CARD_PICTURES_MAX {
        return Err(CardValidationError::TooManyPictures);
    }
    for picture in &pictures.before {
        validate_card_picture(picture, true)?;
    }
    for picture in &pictures.after {
        validate_card_picture(picture, false)?;
    }
    Ok(())
}

fn validate_card_picture(
    picture: &CardPicture,
    is_before: bool,
) -> Result<(), CardValidationError> {
    if !is_valid_entity_id(&picture.artifact_id) {
        return Err(CardValidationError::InvalidArtifactId);
    }
    if picture.caption.trim().is_empty() {
        return Err(CardValidationError::EmptyPictureCaption);
    }
    if picture.caption.len() > CARD_EVIDENCE_TEXT_MAX_BYTES {
        return Err(CardValidationError::PictureCaptionTooLong);
    }
    if picture.alt.trim().is_empty() {
        return Err(CardValidationError::EmptyPictureAlt);
    }
    if picture.alt.len() > CARD_EVIDENCE_TEXT_MAX_BYTES {
        return Err(CardValidationError::PictureAltTooLong);
    }
    if is_before && picture.is_new.is_some() {
        return Err(CardValidationError::IsNewOnBeforePicture);
    }
    Ok(())
}

fn validate_card_checks(checks: &[CardCheck]) -> Result<(), CardValidationError> {
    if checks.len() > CARD_CHECKS_MAX {
        return Err(CardValidationError::TooManyChecks);
    }
    for check in checks {
        validate_check_fields(
            &check.name,
            check.summary.as_deref(),
            check.log_artifact_id.as_deref(),
        )?;
    }
    Ok(())
}

fn validate_check_fields(
    name: &str,
    summary: Option<&str>,
    log_artifact_id: Option<&str>,
) -> Result<(), CardValidationError> {
    if name.trim().is_empty() {
        return Err(CardValidationError::EmptyCheckName);
    }
    if name.len() > CARD_EVIDENCE_TEXT_MAX_BYTES {
        return Err(CardValidationError::CheckNameTooLong);
    }
    if let Some(summary) = summary
        && summary.len() > CARD_EVIDENCE_TEXT_MAX_BYTES
    {
        return Err(CardValidationError::CheckSummaryTooLong);
    }
    if let Some(log_artifact_id) = log_artifact_id
        && !is_valid_entity_id(log_artifact_id)
    {
        return Err(CardValidationError::InvalidLogArtifactId);
    }
    Ok(())
}

/// Validate one recorded CheckFact's ids, commit SHA, and bounded check fields.
pub fn validate_check_fact(fact: &CheckFact) -> Result<(), CardValidationError> {
    let valid_id = |id: &str| is_valid_entity_id(id);
    if !valid_id(&fact.id)
        || !valid_id(&fact.repo_id)
        || fact.task_id.as_deref().is_some_and(|id| !valid_id(id))
        || fact.drone_id.as_deref().is_some_and(|id| !valid_id(id))
    {
        return Err(CardValidationError::InvalidCheckFactId);
    }
    if fact.commit_sha.trim().is_empty() {
        return Err(CardValidationError::EmptyCommitSha);
    }
    validate_check_fields(
        &fact.name,
        Some(fact.summary.as_str()),
        fact.log_artifact_id.as_deref(),
    )
}

/// Project recorded CheckFacts into bounded Card evidence check rows.
///
/// Input order is preserved deterministically. Empty fact summaries map to
/// an absent Card check summary; log artifact ids carry through unchanged.
pub fn project_check_facts(facts: &[CheckFact]) -> Result<Vec<CardCheck>, CardValidationError> {
    if facts.len() > CARD_CHECKS_MAX {
        return Err(CardValidationError::TooManyChecks);
    }
    let mut checks = Vec::with_capacity(facts.len());
    for fact in facts {
        validate_check_fact(fact)?;
        checks.push(CardCheck {
            name: fact.name.clone(),
            status: fact.status,
            summary: (!fact.summary.is_empty()).then(|| fact.summary.clone()),
            log_artifact_id: fact.log_artifact_id.clone(),
        });
    }
    Ok(checks)
}

fn validate_card_title(title: &str) -> Result<(), CardValidationError> {
    if title.trim().is_empty() {
        return Err(CardValidationError::EmptyTitle);
    }
    if title.chars().count() > CARD_TITLE_MAX_CHARS {
        return Err(CardValidationError::TitleTooLong);
    }
    Ok(())
}

fn validate_card_actions(
    author: CardAuthor,
    actions: &[CardActionAuthoring],
) -> Result<Vec<CardAction>, CardValidationError> {
    if actions.len() > CARD_ACTIONS_MAX {
        return Err(CardValidationError::TooManyActions);
    }
    let mut seen_action_ids = BTreeSet::new();
    let mut default_count = 0usize;
    let mut validated = Vec::with_capacity(actions.len());
    for action in actions {
        validate_action(action, author, &mut seen_action_ids, &mut default_count)?;
        validated.push(CardAction {
            id: action.id.clone(),
            label: action.label.clone(),
            default: action.default,
            danger: action.danger,
            declines: action.declines,
            effect: action.effect.clone(),
        });
    }
    if !validated.is_empty() && default_count != 1 {
        return Err(CardValidationError::InvalidDefaultCount);
    }
    Ok(validated)
}

fn validate_drone_author_scope(
    author: &CardAuthorScope,
    task_id: Option<&str>,
    drone_id: Option<&str>,
) -> Result<(), CardValidationError> {
    if let CardAuthorScope::Drone {
        task_id: scope_task_id,
        drone_id: scope_drone_id,
    } = author
    {
        if !is_valid_entity_id(scope_task_id) || !is_valid_entity_id(scope_drone_id) {
            return Err(CardValidationError::InvalidScopeReference);
        }
        let matches_scope =
            task_id == Some(scope_task_id.as_str()) && drone_id == Some(scope_drone_id.as_str());
        if !matches_scope {
            return Err(CardValidationError::InvalidDroneScope);
        }
    }
    Ok(())
}

fn authorize_card_author_identity(
    card_author: CardAuthor,
    task_id: Option<&str>,
    drone_id: Option<&str>,
    author: &CardAuthorScope,
) -> Result<(), CardValidationError> {
    if author.author() != card_author {
        return Err(CardValidationError::NotCardAuthor);
    }
    validate_drone_author_scope(author, task_id, drone_id)
}

fn authorize_card_author(
    status: CardStatus,
    card_author: CardAuthor,
    task_id: Option<&str>,
    drone_id: Option<&str>,
    author: &CardAuthorScope,
) -> Result<(), CardValidationError> {
    if status != CardStatus::Open {
        return Err(CardValidationError::CardNotOpen);
    }
    authorize_card_author_identity(card_author, task_id, drone_id, author)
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
    if let Some(effect) = &action.effect {
        if author != CardAuthor::Host {
            return Err(CardValidationError::EffectNotAllowedForAuthor);
        }
        validate_card_effect(effect)?;
    }
    Ok(())
}

/// Return the cutoff id referenced by a typed [`CardEffect`], when present.
///
/// `OpenProviderSettings` never references a cutoff. `use_other_provider`
/// references one only when it continues a paused turn; its cutoff-free role
/// override reports `None` so cutoff-driven dismissal ignores it.
pub fn card_effect_cutoff_id(effect: &CardEffect) -> Option<&str> {
    match effect {
        CardEffect::OpenProviderSettings(_) => None,
        CardEffect::RetryTurn(payload) => Some(&payload.cutoff_id),
        CardEffect::UseOtherProvider(payload) => payload.cutoff_id.as_deref(),
        CardEffect::StartNewSession(payload) => Some(&payload.cutoff_id),
    }
}

fn validate_card_effect(effect: &CardEffect) -> Result<(), CardValidationError> {
    let Some(cutoff_id) = card_effect_cutoff_id(effect) else {
        return Ok(());
    };
    if !is_valid_entity_id(cutoff_id) {
        return Err(CardValidationError::InvalidEffectCutoffId);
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

pub(crate) fn sha256_hex(body: &str) -> String {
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

/// Borrowed view of the Card state needed to plan a revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardRevisionView<'a> {
    pub status: CardStatus,
    pub author: CardAuthor,
    pub task_id: Option<&'a str>,
    pub drone_id: Option<&'a str>,
    pub title: &'a str,
    pub actions: &'a [CardAction],
    pub body: &'a str,
    pub evidence: Option<&'a CardEvidence>,
}

/// Requested changes to an open Card's current content.
///
/// Omitted fields retain the Card's current title, actions, body, and
/// evidence. Body changes apply the same media and script policy as
/// [`emit_card`], and an omitted body validates and stores the current
/// revision body verbatim. `evidence: Some` replaces the current evidence and
/// `None` retains it; evidence applies atomically with the new revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardRevisionChange {
    pub title: Option<String>,
    pub body: Option<String>,
    pub actions: Option<Vec<CardActionAuthoring>>,
    pub evidence: Option<CardEvidence>,
}

/// Validated content plan for the next immutable Card revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardRevisionPlan {
    pub title: String,
    pub actions: Vec<CardAction>,
    pub body: String,
    pub sha256: String,
    pub evidence: Option<CardEvidence>,
}

/// Validate a revision to an open Card and return the new content plan.
///
/// The store assigns the monotonic revision number and appends the immutable
/// revision row in its transaction. The Card stays open.
pub fn revise_card(
    card: CardRevisionView<'_>,
    author: &CardAuthorScope,
    change: &CardRevisionChange,
) -> Result<CardRevisionPlan, CardValidationError> {
    authorize_card_author(
        card.status,
        card.author,
        card.task_id,
        card.drone_id,
        author,
    )?;

    let title = match &change.title {
        Some(title) => title.clone(),
        None => card.title.to_string(),
    };
    validate_card_title(&title)?;

    let body = match &change.body {
        Some(body) => body.clone(),
        None => card.body.to_string(),
    };
    crate::card_body::validate_card_body(&body)?;

    let actions = match &change.actions {
        Some(actions) => validate_card_actions(author.author(), actions)?,
        None => card.actions.to_vec(),
    };

    let evidence = match &change.evidence {
        Some(evidence) => {
            validate_card_evidence(evidence, author.author())?;
            Some(evidence.clone())
        }
        None => card.evidence.cloned(),
    };

    let sha256 = sha256_hex(&body);
    Ok(CardRevisionPlan {
        title,
        actions,
        body,
        sha256,
        evidence,
    })
}

/// Borrowed view of the Card state needed to plan withdrawal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardWithdrawView<'a> {
    pub status: CardStatus,
    pub author: CardAuthor,
    pub task_id: Option<&'a str>,
    pub drone_id: Option<&'a str>,
}

/// Validate that the actor may withdraw an open Card.
///
/// The Card must be open and authored by the actor; Drone actors must match
/// the Card's stored task and drone scope. View commands act as
/// [`CardAuthorScope::Host`], so they may withdraw Host-authored Cards only.
pub fn plan_card_withdraw(
    card: CardWithdrawView<'_>,
    author: &CardAuthorScope,
) -> Result<(), CardValidationError> {
    authorize_card_author(
        card.status,
        card.author,
        card.task_id,
        card.drone_id,
        author,
    )
}

/// Borrowed view of the Card authorship state needed to plan an agent thread reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardReplyView<'a> {
    pub author: CardAuthor,
    pub task_id: Option<&'a str>,
    pub drone_id: Option<&'a str>,
}

/// Validate that an agent author may reply into a Card's thread.
///
/// Replies never resolve or answer a Card, so the Card may be open, answered,
/// or withdrawn; only author identity, Drone scope, and message body bounds are
/// enforced. View replies act as [`CardAuthorScope::Host`] and validate only
/// the body through [`validate_card_message_body`].
pub fn plan_card_author_reply(
    card: CardReplyView<'_>,
    author: &CardAuthorScope,
    body: &str,
) -> Result<(), CardValidationError> {
    if matches!(author, CardAuthorScope::Host) {
        return Err(CardValidationError::AgentAuthorRequired);
    }
    authorize_card_author_identity(card.author, card.task_id, card.drone_id, author)?;
    validate_card_message_body(body)
}

/// Return the Card action ids a body frame may declare, in Card order.
///
/// Effect-bearing actions stay host-chrome only and are never declared to a
/// frame (ADR 0006, 0011). Notes and action lists with no effect-free actions
/// yield an empty list.
pub fn frame_action_ids(actions: &[CardAction]) -> Vec<String> {
    actions
        .iter()
        .filter(|action| action.effect.is_none())
        .map(|action| action.id.clone())
        .collect()
}

/// Return whether any action carries a typed effect referencing `cutoff_id`.
///
/// Used for Card-driven dismissal of superseded cut-off Cards; dispatch
/// checks the typed effect payloads, never action ids.
pub fn card_actions_reference_cutoff(actions: &[CardAction], cutoff_id: &str) -> bool {
    actions.iter().any(|action| {
        action
            .effect
            .as_ref()
            .and_then(card_effect_cutoff_id)
            .is_some_and(|referenced| referenced == cutoff_id)
    })
}

/// Origin of a Card answer request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardActionSource {
    /// Trusted host chrome (browser View or Neural Lace).
    HostChrome,
    /// The sandboxed body frame.
    Frame,
}

/// Validated plan for answering an open Card with one action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardAnswerPlan {
    pub card_id: String,
    pub revision_id: String,
    pub action_id: String,
    pub answers: Vec<CardAnswer>,
    pub effect: Option<CardEffect>,
    pub author: CardAuthor,
}

/// Validation failure for Card answers and resolutions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardResolutionError {
    /// The Card was already answered or withdrawn.
    CardNotOpen,
    /// Notes carry no actions and cannot be answered.
    NoteNotAnswerable,
    /// The answer command carried an empty action id.
    EmptyActionId,
    /// The action does not exist on the current revision.
    ActionNotFound,
    /// A frame-sourced answer tried to choose an effect-bearing action.
    EffectActionFromFrame,
    /// A non-host-authored Card declared or chose an effect-bearing action.
    EffectNotAllowedForAuthor,
    /// More answers were supplied than allowed.
    TooManyAnswers,
    /// An answer name was empty.
    AnswerNameEmpty,
    /// An answer name exceeded the byte limit.
    AnswerNameTooLong,
    /// Two answers shared a name.
    DuplicateAnswerName,
    /// An answer value exceeded the byte limit.
    AnswerValueTooLarge,
    /// The resolution result did not match the planned action effect.
    EffectResultMismatch,
    /// A failed effect carried an empty or oversized message.
    InvalidEffectFailureMessage,
}

impl CardResolutionError {
    /// Stable sanitized message for this resolution failure.
    pub fn message(self) -> &'static str {
        match self {
            CardResolutionError::CardNotOpen => "card is not open",
            CardResolutionError::NoteNotAnswerable => "note cards cannot be answered",
            CardResolutionError::EmptyActionId => "card action id must not be empty",
            CardResolutionError::ActionNotFound => {
                "card action was not found on the current revision"
            }
            CardResolutionError::EffectActionFromFrame => {
                "effect-bearing card actions must come from host chrome"
            }
            CardResolutionError::EffectNotAllowedForAuthor => {
                "only host-authored cards may use effect-bearing actions"
            }
            CardResolutionError::TooManyAnswers => "card has too many answers",
            CardResolutionError::AnswerNameEmpty => "card answer name must not be empty",
            CardResolutionError::AnswerNameTooLong => "card answer name is too long",
            CardResolutionError::DuplicateAnswerName => "card answer names must be unique",
            CardResolutionError::AnswerValueTooLarge => "card answer value is too large",
            CardResolutionError::EffectResultMismatch => {
                "card resolution result does not match the planned effect"
            }
            CardResolutionError::InvalidEffectFailureMessage => {
                "card effect failure message must be non-empty and within the size limit"
            }
        }
    }
}

impl std::fmt::Display for CardResolutionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for CardResolutionError {}

/// Generate a new Card resolution identifier as a UUIDv7 string.
pub fn new_card_resolution_id() -> String {
    Uuid::now_v7().to_string()
}

/// Generate a new Wake identifier as a UUIDv7 string.
pub fn new_wake_id() -> String {
    Uuid::now_v7().to_string()
}

/// Validate collected question answers against the shared bounds.
pub fn validate_card_answers(answers: &[CardAnswer]) -> Result<(), CardResolutionError> {
    if answers.len() > CARD_QUESTIONS_MAX {
        return Err(CardResolutionError::TooManyAnswers);
    }
    let mut seen_names = BTreeSet::new();
    for answer in answers {
        if answer.name.is_empty() {
            return Err(CardResolutionError::AnswerNameEmpty);
        }
        if answer.name.len() > BRIDGE_CONTROL_NAME_MAX_BYTES {
            return Err(CardResolutionError::AnswerNameTooLong);
        }
        if !seen_names.insert(answer.name.as_str()) {
            return Err(CardResolutionError::DuplicateAnswerName);
        }
        if answer.value.len() > CARD_BRIDGE_VALUE_MAX_BYTES {
            return Err(CardResolutionError::AnswerValueTooLarge);
        }
    }
    Ok(())
}

/// Borrowed view of the Card state needed to plan an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardAnswerView<'a> {
    pub card_id: &'a str,
    pub status: CardStatus,
    pub author: CardAuthor,
    pub current_revision_id: &'a str,
    pub actions: &'a [CardAction],
    pub source: CardActionSource,
}

/// Validate a Card answer against the current revision and author gates and
/// produce the plan the store executes.
pub fn plan_card_answer(
    card: CardAnswerView<'_>,
    action_id: &str,
    answers: &[CardAnswer],
) -> Result<CardAnswerPlan, CardResolutionError> {
    if card.status != CardStatus::Open {
        return Err(CardResolutionError::CardNotOpen);
    }
    if card.actions.is_empty() {
        return Err(CardResolutionError::NoteNotAnswerable);
    }
    if action_id.is_empty() {
        return Err(CardResolutionError::EmptyActionId);
    }
    let action = card
        .actions
        .iter()
        .find(|action| action.id == action_id)
        .ok_or(CardResolutionError::ActionNotFound)?;
    if action.effect.is_some() {
        if card.source == CardActionSource::Frame {
            return Err(CardResolutionError::EffectActionFromFrame);
        }
        if card.author != CardAuthor::Host {
            return Err(CardResolutionError::EffectNotAllowedForAuthor);
        }
    }
    validate_card_answers(answers)?;
    Ok(CardAnswerPlan {
        card_id: card.card_id.to_string(),
        revision_id: card.current_revision_id.to_string(),
        action_id: action.id.clone(),
        answers: answers.to_vec(),
        effect: action.effect.clone(),
        author: card.author,
    })
}

/// Validate that a recorded resolution result matches the planned action
/// effect and carries a bounded failure message when applicable.
pub fn validate_resolution_result(
    planned_effect: Option<&CardEffect>,
    result: &CardResolutionResult,
) -> Result<(), CardResolutionError> {
    match planned_effect {
        None => match result {
            CardResolutionResult::ReplyChoice => Ok(()),
            _ => Err(CardResolutionError::EffectResultMismatch),
        },
        Some(expected) => match result {
            CardResolutionResult::EffectSucceeded(succeeded) if &succeeded.effect == expected => {
                Ok(())
            }
            CardResolutionResult::EffectFailed(failed) if &failed.effect == expected => {
                if failed.message.is_empty() || failed.message.len() > CARD_EFFECT_ERROR_MAX_BYTES {
                    Err(CardResolutionError::InvalidEffectFailureMessage)
                } else {
                    Ok(())
                }
            }
            _ => Err(CardResolutionError::EffectResultMismatch),
        },
    }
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
