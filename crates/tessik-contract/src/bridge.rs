//! Card bridge wire envelope, shared bounds, and strict validation.
//!
//! The host chrome and sandboxed Card frame exchange one closed typed
//! `postMessage` protocol (ADR 0006). Every envelope is a JSON object
//! `{type, content}` where `type` is a snake_case lifecycle tag and
//! `content` is the variant payload. Wire decoding stays forward-compatible
//! and ignores unknown fields like every other contract type; the strict
//! parser rejects unknown fields anywhere and enforces the shared bounds.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use typeshare::typeshare;

/// Bridge protocol version advertised by a child `ready` message.
pub const BRIDGE_PROTOCOL_VERSION: &str = crate::PROTOCOL_VERSION;

/// Maximum bridge `documentId` size in UTF-8 bytes.
pub const BRIDGE_DOCUMENT_ID_MAX_BYTES: usize = 128;

/// Maximum bridge control name size in UTF-8 bytes.
pub const BRIDGE_CONTROL_NAME_MAX_BYTES: usize = 128;

/// Maximum bridge action id size in UTF-8 bytes.
pub const BRIDGE_ACTION_ID_MAX_BYTES: usize = 128;

/// Maximum bridge draft value length in Unicode characters.
pub const BRIDGE_DRAFT_MAX_CHARS: usize = 500;

/// Maximum number of answer entries carried in `init`.
pub const BRIDGE_MAX_ANSWERS: usize = crate::card::CARD_QUESTIONS_MAX;

/// Maximum number of draft entries carried in `init`.
pub const BRIDGE_MAX_DRAFT_ENTRIES: usize = crate::card::CARD_QUESTIONS_MAX;

/// Maximum number of effect-free action ids declared in `init`.
pub const BRIDGE_MAX_ACTION_IDS: usize = crate::card::CARD_ACTIONS_MAX;

/// Minimum host-advertised text scale percentage.
pub const BRIDGE_TEXT_SCALE_MIN: u32 = 50;

/// Maximum host-advertised text scale percentage.
pub const BRIDGE_TEXT_SCALE_MAX: u32 = 300;

/// Maximum child-reported frame height in CSS pixels.
pub const BRIDGE_RESIZE_HEIGHT_MAX: u32 = 100_000;

/// Host ping interval for the visible-only bridge watchdog in milliseconds.
pub const BRIDGE_WATCHDOG_PING_INTERVAL_MS: u64 = 2_000;

/// Consecutive missed pongs before the host tears the frame down.
pub const BRIDGE_WATCHDOG_MAX_MISSED: u32 = 3;

/// Bridge theme shared by the host chrome and a Card frame.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeTheme {
    Dark,
    Light,
}

/// One named answer or draft control value carried over the bridge.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeControlValue {
    pub name: String,
    pub value: String,
}

/// Child-to-host announcement that the frame is mounted and ready.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeReady {
    pub document_id: String,
    pub protocol_version: String,
}

/// Host-to-child initial state sent after `ready`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeInit {
    pub document_id: String,
    pub theme: BridgeTheme,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_scale: Option<u32>,
    pub answers: Vec<BridgeControlValue>,
    pub draft: Vec<BridgeControlValue>,
    pub action_ids: Vec<String>,
    pub held: bool,
}

/// Host-to-child theme change notification.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeThemeChange {
    pub document_id: String,
    pub theme: BridgeTheme,
}

/// Child-to-host frame height report.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeResize {
    pub document_id: String,
    pub height: u32,
}

/// Host-to-child signal releasing a held frame.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeActivate {
    pub document_id: String,
}

/// Host-to-child watchdog ping.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgePing {
    pub document_id: String,
}

/// Child-to-host watchdog pong.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgePong {
    pub document_id: String,
}

/// Closed typed bridge envelope union.
///
/// Tagged adjacently with `type` (snake_case) and `content`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "content", rename_all = "snake_case")]
pub enum BridgeEnvelope {
    Ready(BridgeReady),
    Init(BridgeInit),
    Theme(BridgeThemeChange),
    Resize(BridgeResize),
    Activate(BridgeActivate),
    Ping(BridgePing),
    Pong(BridgePong),
}

/// Direction of a bridge message relative to the host chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeDirection {
    ChildToHost,
    HostToChild,
}

/// Returns the direction of `envelope` on the bridge channel.
pub fn bridge_direction(envelope: &BridgeEnvelope) -> BridgeDirection {
    match envelope {
        BridgeEnvelope::Ready(_) | BridgeEnvelope::Resize(_) | BridgeEnvelope::Pong(_) => {
            BridgeDirection::ChildToHost
        }
        BridgeEnvelope::Init(_)
        | BridgeEnvelope::Theme(_)
        | BridgeEnvelope::Activate(_)
        | BridgeEnvelope::Ping(_) => BridgeDirection::HostToChild,
    }
}

/// Typed refusal from the strict bridge parser and validator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeValidationError {
    MalformedJson(String),
    NonObjectEnvelope,
    MissingTopLevelField(String),
    UnknownTopLevelField(String),
    UnknownMessageTag(String),
    MissingContentField { variant: String, field: String },
    UnknownContentField { variant: String, field: String },
    UnknownNestedField { path: String, field: String },
    InvalidField(String),
    DocumentIdEmpty,
    DocumentIdTooLong { bytes: usize },
    ProtocolVersionInvalid(String),
    ProtocolVersionIncompatible(String),
    TextScaleOutOfRange(u32),
    TooManyAnswers(usize),
    ControlNameEmpty,
    ControlNameTooLong { bytes: usize },
    DuplicateAnswerName(String),
    AnswerValueTooLarge { name: String, bytes: usize },
    TooManyDraftEntries(usize),
    DuplicateDraftName(String),
    DraftValueTooLong { name: String, chars: usize },
    TooManyActionIds(usize),
    ActionIdEmpty,
    ActionIdTooLong { bytes: usize },
    DuplicateActionId(String),
    ResizeHeightTooLarge(u32),
}

impl fmt::Display for BridgeValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedJson(message) => {
                write!(formatter, "malformed bridge envelope JSON: {message}")
            }
            Self::NonObjectEnvelope => {
                write!(formatter, "bridge envelope must be a JSON object")
            }
            Self::MissingTopLevelField(field) => {
                write!(
                    formatter,
                    "bridge envelope is missing top-level field `{field}`"
                )
            }
            Self::UnknownTopLevelField(field) => {
                write!(
                    formatter,
                    "bridge envelope has unknown top-level field `{field}`"
                )
            }
            Self::UnknownMessageTag(tag) => {
                write!(formatter, "unknown bridge message tag `{tag}`")
            }
            Self::MissingContentField { variant, field } => {
                write!(
                    formatter,
                    "bridge `{variant}` content is missing field `{field}`"
                )
            }
            Self::UnknownContentField { variant, field } => {
                write!(
                    formatter,
                    "bridge `{variant}` content has unknown field `{field}`"
                )
            }
            Self::UnknownNestedField { path, field } => {
                write!(formatter, "bridge {path} has unknown field `{field}`")
            }
            Self::InvalidField(message) => {
                write!(formatter, "invalid bridge envelope field: {message}")
            }
            Self::DocumentIdEmpty => {
                write!(formatter, "bridge documentId must not be empty")
            }
            Self::DocumentIdTooLong { bytes } => write!(
                formatter,
                "bridge documentId is too long: {bytes} bytes exceeds {} bytes",
                BRIDGE_DOCUMENT_ID_MAX_BYTES
            ),
            Self::ProtocolVersionInvalid(version) => write!(
                formatter,
                "bridge protocolVersion `{version}` is not a valid major.minor.patch version"
            ),
            Self::ProtocolVersionIncompatible(version) => write!(
                formatter,
                "bridge protocolVersion `{version}` is not compatible with {BRIDGE_PROTOCOL_VERSION}"
            ),
            Self::TextScaleOutOfRange(value) => write!(
                formatter,
                "bridge textScale {value} is outside {BRIDGE_TEXT_SCALE_MIN}..={BRIDGE_TEXT_SCALE_MAX}"
            ),
            Self::TooManyAnswers(count) => write!(
                formatter,
                "bridge answers has {count} entries, exceeding the maximum of {BRIDGE_MAX_ANSWERS}"
            ),
            Self::ControlNameEmpty => {
                write!(formatter, "bridge control name must not be empty")
            }
            Self::ControlNameTooLong { bytes } => write!(
                formatter,
                "bridge control name is too long: {bytes} bytes exceeds {} bytes",
                BRIDGE_CONTROL_NAME_MAX_BYTES
            ),
            Self::DuplicateAnswerName(name) => {
                write!(formatter, "duplicate bridge answer name `{name}`")
            }
            Self::AnswerValueTooLarge { name, bytes } => write!(
                formatter,
                "bridge answer `{name}` value is too large: {bytes} bytes exceeds {} bytes",
                crate::card::CARD_BRIDGE_VALUE_MAX_BYTES
            ),
            Self::TooManyDraftEntries(count) => write!(
                formatter,
                "bridge draft has {count} entries, exceeding the maximum of {BRIDGE_MAX_DRAFT_ENTRIES}"
            ),
            Self::DuplicateDraftName(name) => {
                write!(formatter, "duplicate bridge draft name `{name}`")
            }
            Self::DraftValueTooLong { name, chars } => write!(
                formatter,
                "bridge draft `{name}` value is too long: {chars} characters exceeds {BRIDGE_DRAFT_MAX_CHARS} characters"
            ),
            Self::TooManyActionIds(count) => write!(
                formatter,
                "bridge actionIds has {count} entries, exceeding the maximum of {BRIDGE_MAX_ACTION_IDS}"
            ),
            Self::ActionIdEmpty => {
                write!(formatter, "bridge actionId must not be empty")
            }
            Self::ActionIdTooLong { bytes } => write!(
                formatter,
                "bridge actionId is too long: {bytes} bytes exceeds {} bytes",
                BRIDGE_ACTION_ID_MAX_BYTES
            ),
            Self::DuplicateActionId(action_id) => {
                write!(formatter, "duplicate bridge actionId `{action_id}`")
            }
            Self::ResizeHeightTooLarge(height) => write!(
                formatter,
                "bridge resize height {height} exceeds the maximum of {BRIDGE_RESIZE_HEIGHT_MAX}"
            ),
        }
    }
}

impl std::error::Error for BridgeValidationError {}

const READY_REQUIRED: &[&str] = &["documentId", "protocolVersion"];
const INIT_REQUIRED: &[&str] = &[
    "documentId",
    "theme",
    "answers",
    "draft",
    "actionIds",
    "held",
];
const INIT_ALLOWED: &[&str] = &[
    "documentId",
    "theme",
    "textScale",
    "answers",
    "draft",
    "actionIds",
    "held",
];
const THEME_REQUIRED: &[&str] = &["documentId", "theme"];
const RESIZE_REQUIRED: &[&str] = &["documentId", "height"];
const DOCUMENT_REQUIRED: &[&str] = &["documentId"];

fn variant_fields(
    tag: &str,
) -> Option<(
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
)> {
    match tag {
        "ready" => Some(("ready", READY_REQUIRED, READY_REQUIRED)),
        "init" => Some(("init", INIT_REQUIRED, INIT_ALLOWED)),
        "theme" => Some(("theme", THEME_REQUIRED, THEME_REQUIRED)),
        "resize" => Some(("resize", RESIZE_REQUIRED, RESIZE_REQUIRED)),
        "activate" => Some(("activate", DOCUMENT_REQUIRED, DOCUMENT_REQUIRED)),
        "ping" => Some(("ping", DOCUMENT_REQUIRED, DOCUMENT_REQUIRED)),
        "pong" => Some(("pong", DOCUMENT_REQUIRED, DOCUMENT_REQUIRED)),
        _ => None,
    }
}

/// Validate a decoded bridge envelope against every shared bound.
pub fn validate_bridge_envelope(envelope: &BridgeEnvelope) -> Result<(), BridgeValidationError> {
    match envelope {
        BridgeEnvelope::Ready(ready) => {
            validate_document_id(&ready.document_id)?;
            if crate::parse_protocol_major(&ready.protocol_version).is_none() {
                return Err(BridgeValidationError::ProtocolVersionInvalid(
                    ready.protocol_version.clone(),
                ));
            }
            if !crate::protocol_major_matches(&ready.protocol_version) {
                return Err(BridgeValidationError::ProtocolVersionIncompatible(
                    ready.protocol_version.clone(),
                ));
            }
            Ok(())
        }
        BridgeEnvelope::Init(init) => {
            validate_document_id(&init.document_id)?;
            if let Some(text_scale) = init.text_scale
                && !(BRIDGE_TEXT_SCALE_MIN..=BRIDGE_TEXT_SCALE_MAX).contains(&text_scale)
            {
                return Err(BridgeValidationError::TextScaleOutOfRange(text_scale));
            }
            if init.answers.len() > BRIDGE_MAX_ANSWERS {
                return Err(BridgeValidationError::TooManyAnswers(init.answers.len()));
            }
            let mut answer_names = BTreeSet::new();
            for answer in &init.answers {
                validate_control_name(&answer.name)?;
                if !answer_names.insert(answer.name.as_str()) {
                    return Err(BridgeValidationError::DuplicateAnswerName(
                        answer.name.clone(),
                    ));
                }
                if answer.value.len() > crate::card::CARD_BRIDGE_VALUE_MAX_BYTES {
                    return Err(BridgeValidationError::AnswerValueTooLarge {
                        name: answer.name.clone(),
                        bytes: answer.value.len(),
                    });
                }
            }
            if init.draft.len() > BRIDGE_MAX_DRAFT_ENTRIES {
                return Err(BridgeValidationError::TooManyDraftEntries(init.draft.len()));
            }
            let mut draft_names = BTreeSet::new();
            for entry in &init.draft {
                validate_control_name(&entry.name)?;
                if !draft_names.insert(entry.name.as_str()) {
                    return Err(BridgeValidationError::DuplicateDraftName(
                        entry.name.clone(),
                    ));
                }
                let chars = entry.value.chars().count();
                if chars > BRIDGE_DRAFT_MAX_CHARS {
                    return Err(BridgeValidationError::DraftValueTooLong {
                        name: entry.name.clone(),
                        chars,
                    });
                }
            }
            if init.action_ids.len() > BRIDGE_MAX_ACTION_IDS {
                return Err(BridgeValidationError::TooManyActionIds(
                    init.action_ids.len(),
                ));
            }
            let mut action_ids = BTreeSet::new();
            for action_id in &init.action_ids {
                if action_id.is_empty() {
                    return Err(BridgeValidationError::ActionIdEmpty);
                }
                if action_id.len() > BRIDGE_ACTION_ID_MAX_BYTES {
                    return Err(BridgeValidationError::ActionIdTooLong {
                        bytes: action_id.len(),
                    });
                }
                if !action_ids.insert(action_id.as_str()) {
                    return Err(BridgeValidationError::DuplicateActionId(action_id.clone()));
                }
            }
            Ok(())
        }
        BridgeEnvelope::Theme(theme) => validate_document_id(&theme.document_id),
        BridgeEnvelope::Resize(resize) => {
            validate_document_id(&resize.document_id)?;
            if resize.height > BRIDGE_RESIZE_HEIGHT_MAX {
                return Err(BridgeValidationError::ResizeHeightTooLarge(resize.height));
            }
            Ok(())
        }
        BridgeEnvelope::Activate(activate) => validate_document_id(&activate.document_id),
        BridgeEnvelope::Ping(ping) => validate_document_id(&ping.document_id),
        BridgeEnvelope::Pong(pong) => validate_document_id(&pong.document_id),
    }
}

fn validate_document_id(document_id: &str) -> Result<(), BridgeValidationError> {
    if document_id.is_empty() {
        return Err(BridgeValidationError::DocumentIdEmpty);
    }
    if document_id.len() > BRIDGE_DOCUMENT_ID_MAX_BYTES {
        return Err(BridgeValidationError::DocumentIdTooLong {
            bytes: document_id.len(),
        });
    }
    Ok(())
}

fn validate_control_name(name: &str) -> Result<(), BridgeValidationError> {
    if name.is_empty() {
        return Err(BridgeValidationError::ControlNameEmpty);
    }
    if name.len() > BRIDGE_CONTROL_NAME_MAX_BYTES {
        return Err(BridgeValidationError::ControlNameTooLong { bytes: name.len() });
    }
    Ok(())
}

/// Parse and strictly validate a bridge envelope JSON string.
///
/// Unlike standard serde wire decoding, the strict parser rejects unknown
/// fields at the envelope, content, and nested control-entry levels.
pub fn parse_bridge_envelope_strict(input: &str) -> Result<BridgeEnvelope, BridgeValidationError> {
    let value: Value = serde_json::from_str(input)
        .map_err(|error| BridgeValidationError::MalformedJson(error.to_string()))?;
    let Value::Object(object) = value else {
        return Err(BridgeValidationError::NonObjectEnvelope);
    };

    for key in object.keys() {
        if key != "type" && key != "content" {
            return Err(BridgeValidationError::UnknownTopLevelField(key.clone()));
        }
    }

    let tag = match object.get("type") {
        Some(Value::String(tag)) => tag.clone(),
        Some(_) => {
            return Err(BridgeValidationError::InvalidField(
                "type must be a string".to_string(),
            ));
        }
        None => {
            return Err(BridgeValidationError::MissingTopLevelField(
                "type".to_string(),
            ));
        }
    };
    let content = match object.get("content") {
        Some(Value::Object(content)) => content,
        Some(_) => {
            return Err(BridgeValidationError::InvalidField(
                "content must be a JSON object".to_string(),
            ));
        }
        None => {
            return Err(BridgeValidationError::MissingTopLevelField(
                "content".to_string(),
            ));
        }
    };

    let Some((variant, required, allowed)) = variant_fields(&tag) else {
        return Err(BridgeValidationError::UnknownMessageTag(tag));
    };

    for key in content.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(BridgeValidationError::UnknownContentField {
                variant: variant.to_string(),
                field: key.clone(),
            });
        }
    }
    for field in required {
        if !content.contains_key(*field) {
            return Err(BridgeValidationError::MissingContentField {
                variant: variant.to_string(),
                field: (*field).to_string(),
            });
        }
    }

    if tag == "init" {
        for field in ["answers", "draft"] {
            if let Some(Value::Array(entries)) = content.get(field) {
                for (index, entry) in entries.iter().enumerate() {
                    if let Value::Object(entry) = entry {
                        for key in entry.keys() {
                            if key != "name" && key != "value" {
                                return Err(BridgeValidationError::UnknownNestedField {
                                    path: format!("init.{field}[{index}]"),
                                    field: key.clone(),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    let envelope: BridgeEnvelope = serde_json::from_value(Value::Object(object))
        .map_err(|error| BridgeValidationError::InvalidField(error.to_string()))?;
    validate_bridge_envelope(&envelope)?;
    Ok(envelope)
}
