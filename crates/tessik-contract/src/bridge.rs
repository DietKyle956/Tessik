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

/// Maximum bridge `requestId` size in UTF-8 bytes.
pub const BRIDGE_REQUEST_ID_MAX_BYTES: usize = 128;

/// Host timeout for a `collect` response in milliseconds.
pub const BRIDGE_COLLECT_TIMEOUT_MS: u64 = 2_000;

/// Maximum number of declared one-shot reads in `init.surface`.
pub const BRIDGE_MAX_DECLARED_READS: usize = 64;

/// Maximum number of declared expandable body parts in `init.surface`.
pub const BRIDGE_MAX_EXPAND_PARTS: usize = 64;

/// Maximum number of declared card-scope artifacts in `init.surface`.
pub const BRIDGE_MAX_OPENER_ARTIFACTS: usize = 64;

/// Maximum number of declared external links in `init.surface`.
pub const BRIDGE_MAX_OPENER_LINKS: usize = 64;

/// Maximum number of page words carried by a `find_page` message.
pub const BRIDGE_FIND_WORDS_MAX: usize = 256;

/// Maximum size of one `find_page` word in UTF-8 bytes.
pub const BRIDGE_FIND_WORD_MAX_BYTES: usize = 128;

/// Maximum number of mark offsets carried by a `find_marks` message.
pub const BRIDGE_FIND_MARKS_MAX: usize = 256;

/// Maximum page index accepted by `find_page` and `find_marks`.
pub const BRIDGE_FIND_PAGE_INDEX_MAX: u32 = 10_000;

/// Maximum mark offset accepted by `find_marks`.
pub const BRIDGE_FIND_OFFSET_MAX: u32 = 1_000_000;

/// Maximum match count accepted by `find_marks`.
pub const BRIDGE_FIND_COUNT_MAX: u32 = 10_000;

/// Maximum size of a `key_offer` key or code in UTF-8 bytes.
pub const BRIDGE_KEY_MAX_BYTES: usize = 64;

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

/// Host-handled opener requested by a Card frame.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeOpenerKind {
    ArtifactViewer,
    DraftInsertion,
    ExternalLink,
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

/// Effect-free surface declared by the host document in `init`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeDeclaredSurface {
    pub action_ids: Vec<String>,
    pub questions: Vec<String>,
    pub reads: Vec<String>,
    pub expand_parts: Vec<String>,
    pub opener_artifacts: Vec<String>,
    pub opener_external_links: Vec<String>,
    pub opener_draft_insertion: bool,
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
    pub surface: BridgeDeclaredSurface,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expand_state: Option<String>,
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

/// Host-to-child request for the current named control values.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCollect {
    pub document_id: String,
    pub request_id: String,
}

/// Child-to-host response to [`BridgeCollect`] with named control values.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCollected {
    pub document_id: String,
    pub request_id: String,
    pub values: Vec<BridgeControlValue>,
}

/// Child-to-host raise of one declared effect-free action.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeActionRaise {
    pub document_id: String,
    pub action_id: String,
    pub value: String,
}

/// Child-to-host one-shot request to read declared text or artifact content.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeReadText {
    pub document_id: String,
    pub request_id: String,
    pub target_id: String,
}

/// Host-to-child response to [`BridgeReadText`].
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeReadTextResult {
    pub document_id: String,
    pub request_id: String,
    pub target_id: String,
    pub text: String,
}

/// Child-to-host request to expand one declared body part.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeExpandRequest {
    pub document_id: String,
    pub part_id: String,
    pub state: String,
}

/// Child-to-host page words for host-performed find matching.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeFindPage {
    pub document_id: String,
    pub page_index: u32,
    pub words: Vec<String>,
}

/// Host-to-child find mark offsets and count.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeFindMarks {
    pub document_id: String,
    pub page_index: u32,
    pub marks: Vec<u32>,
    pub count: u32,
}

/// Host-to-child trusted native key press offered to the focused frame.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeKeyOffer {
    pub document_id: String,
    pub key: String,
    pub code: String,
    pub ctrl_key: bool,
    pub alt_key: bool,
    pub shift_key: bool,
    pub meta_key: bool,
}

/// Child-to-host request for a host-handled artifact, draft, or link opener.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeOpenerRequest {
    pub document_id: String,
    pub kind: BridgeOpenerKind,
    pub value: String,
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
    Collect(BridgeCollect),
    Collected(BridgeCollected),
    Action(BridgeActionRaise),
    ReadText(BridgeReadText),
    ReadTextResult(BridgeReadTextResult),
    ExpandRequest(BridgeExpandRequest),
    FindPage(BridgeFindPage),
    FindMarks(BridgeFindMarks),
    KeyOffer(BridgeKeyOffer),
    OpenerRequest(BridgeOpenerRequest),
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
        BridgeEnvelope::Ready(_)
        | BridgeEnvelope::Resize(_)
        | BridgeEnvelope::Pong(_)
        | BridgeEnvelope::Collected(_)
        | BridgeEnvelope::Action(_)
        | BridgeEnvelope::ReadText(_)
        | BridgeEnvelope::ExpandRequest(_)
        | BridgeEnvelope::FindPage(_)
        | BridgeEnvelope::OpenerRequest(_) => BridgeDirection::ChildToHost,
        BridgeEnvelope::Init(_)
        | BridgeEnvelope::Theme(_)
        | BridgeEnvelope::Activate(_)
        | BridgeEnvelope::Ping(_)
        | BridgeEnvelope::Collect(_)
        | BridgeEnvelope::ReadTextResult(_)
        | BridgeEnvelope::FindMarks(_)
        | BridgeEnvelope::KeyOffer(_) => BridgeDirection::HostToChild,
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
    MissingNestedField { path: String, field: String },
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
    RequestIdEmpty,
    RequestIdTooLong { bytes: usize },
    TooManyCollectedValues(usize),
    DuplicateCollectedName(String),
    CollectedValueTooLarge { name: String, bytes: usize },
    ActionValueTooLarge { bytes: usize },
    TargetIdEmpty,
    TargetIdTooLong { bytes: usize },
    ReadTextTooLarge { bytes: usize },
    PageIndexTooLarge(u32),
    TooManyFindWords(usize),
    FindWordTooLong { index: usize, bytes: usize },
    TooManyFindMarks(usize),
    FindMarkOffsetTooLarge { index: usize, value: u32 },
    FindCountTooLarge(u32),
    KeyEmpty,
    KeyTooLong { bytes: usize },
    KeyCodeEmpty,
    KeyCodeTooLong { bytes: usize },
    OpenerValueEmpty,
    OpenerValueTooLarge { bytes: usize },
    TooManyQuestions(usize),
    QuestionEmpty,
    QuestionTooLong { bytes: usize },
    DuplicateQuestion(String),
    TooManyReads(usize),
    ReadIdEmpty,
    ReadIdTooLong { bytes: usize },
    DuplicateReadId(String),
    TooManyExpandParts(usize),
    ExpandPartIdEmpty,
    ExpandPartIdTooLong { bytes: usize },
    DuplicateExpandPartId(String),
    TooManyOpenerArtifacts(usize),
    OpenerArtifactEmpty,
    OpenerArtifactTooLong { bytes: usize },
    DuplicateOpenerArtifact(String),
    TooManyOpenerLinks(usize),
    OpenerLinkTooLong { bytes: usize },
    DuplicateOpenerLink(String),
    UnsafeExternalLink(String),
    ExpandStateTooLarge { bytes: usize },
    UndeclaredAnswerName(String),
    UndeclaredDraftName(String),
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
            Self::MissingNestedField { path, field } => {
                write!(formatter, "bridge {path} is missing field `{field}`")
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
            Self::RequestIdEmpty => {
                write!(formatter, "bridge requestId must not be empty")
            }
            Self::RequestIdTooLong { bytes } => write!(
                formatter,
                "bridge requestId is too long: {bytes} bytes exceeds {BRIDGE_REQUEST_ID_MAX_BYTES} bytes"
            ),
            Self::TooManyCollectedValues(count) => write!(
                formatter,
                "bridge collected values has {count} entries, exceeding the maximum of {}",
                crate::card::CARD_QUESTIONS_MAX
            ),
            Self::DuplicateCollectedName(name) => {
                write!(formatter, "duplicate bridge collected name `{name}`")
            }
            Self::CollectedValueTooLarge { name, bytes } => write!(
                formatter,
                "bridge collected `{name}` value is too large: {bytes} bytes exceeds {} bytes",
                crate::card::CARD_BRIDGE_VALUE_MAX_BYTES
            ),
            Self::ActionValueTooLarge { bytes } => write!(
                formatter,
                "bridge action value is too large: {bytes} bytes exceeds {} bytes",
                crate::card::CARD_BRIDGE_VALUE_MAX_BYTES
            ),
            Self::TargetIdEmpty => {
                write!(formatter, "bridge targetId must not be empty")
            }
            Self::TargetIdTooLong { bytes } => write!(
                formatter,
                "bridge targetId is too long: {bytes} bytes exceeds {DECLARED_ID_MAX_BYTES} bytes"
            ),
            Self::ReadTextTooLarge { bytes } => write!(
                formatter,
                "bridge read_text text is too large: {bytes} bytes exceeds {} bytes",
                crate::card::CARD_BRIDGE_VALUE_MAX_BYTES
            ),
            Self::PageIndexTooLarge(index) => write!(
                formatter,
                "bridge pageIndex {index} exceeds the maximum of {BRIDGE_FIND_PAGE_INDEX_MAX}"
            ),
            Self::TooManyFindWords(count) => write!(
                formatter,
                "bridge find_page words has {count} entries, exceeding the maximum of {BRIDGE_FIND_WORDS_MAX}"
            ),
            Self::FindWordTooLong { index, bytes } => write!(
                formatter,
                "bridge find_page words[{index}] is too long: {bytes} bytes exceeds {BRIDGE_FIND_WORD_MAX_BYTES} bytes"
            ),
            Self::TooManyFindMarks(count) => write!(
                formatter,
                "bridge find_marks marks has {count} entries, exceeding the maximum of {BRIDGE_FIND_MARKS_MAX}"
            ),
            Self::FindMarkOffsetTooLarge { index, value } => write!(
                formatter,
                "bridge find_marks marks[{index}] offset {value} exceeds the maximum of {BRIDGE_FIND_OFFSET_MAX}"
            ),
            Self::FindCountTooLarge(count) => write!(
                formatter,
                "bridge find_marks count {count} exceeds the maximum of {BRIDGE_FIND_COUNT_MAX}"
            ),
            Self::KeyEmpty => {
                write!(formatter, "bridge key_offer key must not be empty")
            }
            Self::KeyTooLong { bytes } => write!(
                formatter,
                "bridge key_offer key is too long: {bytes} bytes exceeds {BRIDGE_KEY_MAX_BYTES} bytes"
            ),
            Self::KeyCodeEmpty => {
                write!(formatter, "bridge key_offer code must not be empty")
            }
            Self::KeyCodeTooLong { bytes } => write!(
                formatter,
                "bridge key_offer code is too long: {bytes} bytes exceeds {BRIDGE_KEY_MAX_BYTES} bytes"
            ),
            Self::OpenerValueEmpty => {
                write!(formatter, "bridge opener_request value must not be empty")
            }
            Self::OpenerValueTooLarge { bytes } => write!(
                formatter,
                "bridge opener_request value is too large: {bytes} bytes exceeds {} bytes",
                crate::card::CARD_BRIDGE_VALUE_MAX_BYTES
            ),
            Self::TooManyQuestions(count) => write!(
                formatter,
                "bridge surface questions has {count} entries, exceeding the maximum of {}",
                crate::card::CARD_QUESTIONS_MAX
            ),
            Self::QuestionEmpty => {
                write!(formatter, "bridge question name must not be empty")
            }
            Self::QuestionTooLong { bytes } => write!(
                formatter,
                "bridge question name is too long: {bytes} bytes exceeds {} bytes",
                BRIDGE_CONTROL_NAME_MAX_BYTES
            ),
            Self::DuplicateQuestion(name) => {
                write!(formatter, "duplicate bridge question `{name}`")
            }
            Self::TooManyReads(count) => write!(
                formatter,
                "bridge surface reads has {count} entries, exceeding the maximum of {BRIDGE_MAX_DECLARED_READS}"
            ),
            Self::ReadIdEmpty => {
                write!(formatter, "bridge read id must not be empty")
            }
            Self::ReadIdTooLong { bytes } => write!(
                formatter,
                "bridge read id is too long: {bytes} bytes exceeds {DECLARED_ID_MAX_BYTES} bytes"
            ),
            Self::DuplicateReadId(read_id) => {
                write!(formatter, "duplicate bridge read id `{read_id}`")
            }
            Self::TooManyExpandParts(count) => write!(
                formatter,
                "bridge surface expandParts has {count} entries, exceeding the maximum of {BRIDGE_MAX_EXPAND_PARTS}"
            ),
            Self::ExpandPartIdEmpty => {
                write!(formatter, "bridge expand part id must not be empty")
            }
            Self::ExpandPartIdTooLong { bytes } => write!(
                formatter,
                "bridge expand part id is too long: {bytes} bytes exceeds {DECLARED_ID_MAX_BYTES} bytes"
            ),
            Self::DuplicateExpandPartId(part_id) => {
                write!(formatter, "duplicate bridge expand part id `{part_id}`")
            }
            Self::TooManyOpenerArtifacts(count) => write!(
                formatter,
                "bridge surface openerArtifacts has {count} entries, exceeding the maximum of {BRIDGE_MAX_OPENER_ARTIFACTS}"
            ),
            Self::OpenerArtifactEmpty => {
                write!(formatter, "bridge opener artifact id must not be empty")
            }
            Self::OpenerArtifactTooLong { bytes } => write!(
                formatter,
                "bridge opener artifact id is too long: {bytes} bytes exceeds {DECLARED_ID_MAX_BYTES} bytes"
            ),
            Self::DuplicateOpenerArtifact(artifact_id) => {
                write!(
                    formatter,
                    "duplicate bridge opener artifact `{artifact_id}`"
                )
            }
            Self::TooManyOpenerLinks(count) => write!(
                formatter,
                "bridge surface openerExternalLinks has {count} entries, exceeding the maximum of {BRIDGE_MAX_OPENER_LINKS}"
            ),
            Self::OpenerLinkTooLong { bytes } => write!(
                formatter,
                "bridge opener external link is too long: {bytes} bytes exceeds {} bytes",
                crate::card::CARD_BRIDGE_VALUE_MAX_BYTES
            ),
            Self::DuplicateOpenerLink(link) => {
                write!(formatter, "duplicate bridge opener external link `{link}`")
            }
            Self::UnsafeExternalLink(link) => write!(
                formatter,
                "bridge external link `{link}` is not a safe http(s) URL"
            ),
            Self::ExpandStateTooLarge { bytes } => write!(
                formatter,
                "bridge expandState is too large: {bytes} bytes exceeds {} bytes",
                crate::card::CARD_EXPAND_STATE_MAX_BYTES
            ),
            Self::UndeclaredAnswerName(name) => write!(
                formatter,
                "bridge answer `{name}` is not declared in surface questions"
            ),
            Self::UndeclaredDraftName(name) => write!(
                formatter,
                "bridge draft `{name}` is not declared in surface questions"
            ),
            Self::ResizeHeightTooLarge(height) => write!(
                formatter,
                "bridge resize height {height} exceeds the maximum of {BRIDGE_RESIZE_HEIGHT_MAX}"
            ),
        }
    }
}

impl std::error::Error for BridgeValidationError {}

const DECLARED_ID_MAX_BYTES: usize = 128;

const READY_REQUIRED: &[&str] = &["documentId", "protocolVersion"];
const INIT_REQUIRED: &[&str] = &["documentId", "theme", "answers", "draft", "surface", "held"];
const INIT_ALLOWED: &[&str] = &[
    "documentId",
    "theme",
    "textScale",
    "answers",
    "draft",
    "surface",
    "expandState",
    "held",
];
const SURFACE_REQUIRED: &[&str] = &[
    "actionIds",
    "questions",
    "reads",
    "expandParts",
    "openerArtifacts",
    "openerExternalLinks",
    "openerDraftInsertion",
];
const THEME_REQUIRED: &[&str] = &["documentId", "theme"];
const RESIZE_REQUIRED: &[&str] = &["documentId", "height"];
const DOCUMENT_REQUIRED: &[&str] = &["documentId"];
const COLLECT_REQUIRED: &[&str] = &["documentId", "requestId"];
const COLLECTED_REQUIRED: &[&str] = &["documentId", "requestId", "values"];
const ACTION_REQUIRED: &[&str] = &["documentId", "actionId", "value"];
const READ_TEXT_REQUIRED: &[&str] = &["documentId", "requestId", "targetId"];
const READ_TEXT_RESULT_REQUIRED: &[&str] = &["documentId", "requestId", "targetId", "text"];
const EXPAND_REQUEST_REQUIRED: &[&str] = &["documentId", "partId", "state"];
const FIND_PAGE_REQUIRED: &[&str] = &["documentId", "pageIndex", "words"];
const FIND_MARKS_REQUIRED: &[&str] = &["documentId", "pageIndex", "marks", "count"];
const KEY_OFFER_REQUIRED: &[&str] = &[
    "documentId",
    "key",
    "code",
    "ctrlKey",
    "altKey",
    "shiftKey",
    "metaKey",
];
const OPENER_REQUEST_REQUIRED: &[&str] = &["documentId", "kind", "value"];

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
        "collect" => Some(("collect", COLLECT_REQUIRED, COLLECT_REQUIRED)),
        "collected" => Some(("collected", COLLECTED_REQUIRED, COLLECTED_REQUIRED)),
        "action" => Some(("action", ACTION_REQUIRED, ACTION_REQUIRED)),
        "read_text" => Some(("read_text", READ_TEXT_REQUIRED, READ_TEXT_REQUIRED)),
        "read_text_result" => Some((
            "read_text_result",
            READ_TEXT_RESULT_REQUIRED,
            READ_TEXT_RESULT_REQUIRED,
        )),
        "expand_request" => Some((
            "expand_request",
            EXPAND_REQUEST_REQUIRED,
            EXPAND_REQUEST_REQUIRED,
        )),
        "find_page" => Some(("find_page", FIND_PAGE_REQUIRED, FIND_PAGE_REQUIRED)),
        "find_marks" => Some(("find_marks", FIND_MARKS_REQUIRED, FIND_MARKS_REQUIRED)),
        "key_offer" => Some(("key_offer", KEY_OFFER_REQUIRED, KEY_OFFER_REQUIRED)),
        "opener_request" => Some((
            "opener_request",
            OPENER_REQUEST_REQUIRED,
            OPENER_REQUEST_REQUIRED,
        )),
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
            validate_declared_surface(&init.surface)?;
            let declared_questions: BTreeSet<&str> =
                init.surface.questions.iter().map(String::as_str).collect();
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
            for answer in &init.answers {
                if !declared_questions.contains(answer.name.as_str()) {
                    return Err(BridgeValidationError::UndeclaredAnswerName(
                        answer.name.clone(),
                    ));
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
            for entry in &init.draft {
                if !declared_questions.contains(entry.name.as_str()) {
                    return Err(BridgeValidationError::UndeclaredDraftName(
                        entry.name.clone(),
                    ));
                }
            }
            if let Some(expand_state) = &init.expand_state
                && expand_state.len() > crate::card::CARD_EXPAND_STATE_MAX_BYTES
            {
                return Err(BridgeValidationError::ExpandStateTooLarge {
                    bytes: expand_state.len(),
                });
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
        BridgeEnvelope::Collect(collect) => {
            validate_document_id(&collect.document_id)?;
            validate_request_id(&collect.request_id)
        }
        BridgeEnvelope::Collected(collected) => {
            validate_document_id(&collected.document_id)?;
            validate_request_id(&collected.request_id)?;
            if collected.values.len() > crate::card::CARD_QUESTIONS_MAX {
                return Err(BridgeValidationError::TooManyCollectedValues(
                    collected.values.len(),
                ));
            }
            let mut names = BTreeSet::new();
            for value in &collected.values {
                validate_control_name(&value.name)?;
                if !names.insert(value.name.as_str()) {
                    return Err(BridgeValidationError::DuplicateCollectedName(
                        value.name.clone(),
                    ));
                }
                if value.value.len() > crate::card::CARD_BRIDGE_VALUE_MAX_BYTES {
                    return Err(BridgeValidationError::CollectedValueTooLarge {
                        name: value.name.clone(),
                        bytes: value.value.len(),
                    });
                }
            }
            Ok(())
        }
        BridgeEnvelope::Action(action) => {
            validate_document_id(&action.document_id)?;
            if action.action_id.is_empty() {
                return Err(BridgeValidationError::ActionIdEmpty);
            }
            if action.action_id.len() > BRIDGE_ACTION_ID_MAX_BYTES {
                return Err(BridgeValidationError::ActionIdTooLong {
                    bytes: action.action_id.len(),
                });
            }
            if action.value.len() > crate::card::CARD_BRIDGE_VALUE_MAX_BYTES {
                return Err(BridgeValidationError::ActionValueTooLarge {
                    bytes: action.value.len(),
                });
            }
            Ok(())
        }
        BridgeEnvelope::ReadText(read_text) => {
            validate_document_id(&read_text.document_id)?;
            validate_request_id(&read_text.request_id)?;
            validate_target_id(&read_text.target_id)
        }
        BridgeEnvelope::ReadTextResult(result) => {
            validate_document_id(&result.document_id)?;
            validate_request_id(&result.request_id)?;
            validate_target_id(&result.target_id)?;
            if result.text.len() > crate::card::CARD_BRIDGE_VALUE_MAX_BYTES {
                return Err(BridgeValidationError::ReadTextTooLarge {
                    bytes: result.text.len(),
                });
            }
            Ok(())
        }
        BridgeEnvelope::ExpandRequest(request) => {
            validate_document_id(&request.document_id)?;
            if request.part_id.is_empty() {
                return Err(BridgeValidationError::ExpandPartIdEmpty);
            }
            if request.part_id.len() > DECLARED_ID_MAX_BYTES {
                return Err(BridgeValidationError::ExpandPartIdTooLong {
                    bytes: request.part_id.len(),
                });
            }
            if request.state.len() > crate::card::CARD_EXPAND_STATE_MAX_BYTES {
                return Err(BridgeValidationError::ExpandStateTooLarge {
                    bytes: request.state.len(),
                });
            }
            Ok(())
        }
        BridgeEnvelope::FindPage(find_page) => {
            validate_document_id(&find_page.document_id)?;
            if find_page.page_index > BRIDGE_FIND_PAGE_INDEX_MAX {
                return Err(BridgeValidationError::PageIndexTooLarge(
                    find_page.page_index,
                ));
            }
            if find_page.words.len() > BRIDGE_FIND_WORDS_MAX {
                return Err(BridgeValidationError::TooManyFindWords(
                    find_page.words.len(),
                ));
            }
            for (index, word) in find_page.words.iter().enumerate() {
                if word.len() > BRIDGE_FIND_WORD_MAX_BYTES {
                    return Err(BridgeValidationError::FindWordTooLong {
                        index,
                        bytes: word.len(),
                    });
                }
            }
            Ok(())
        }
        BridgeEnvelope::FindMarks(find_marks) => {
            validate_document_id(&find_marks.document_id)?;
            if find_marks.page_index > BRIDGE_FIND_PAGE_INDEX_MAX {
                return Err(BridgeValidationError::PageIndexTooLarge(
                    find_marks.page_index,
                ));
            }
            if find_marks.marks.len() > BRIDGE_FIND_MARKS_MAX {
                return Err(BridgeValidationError::TooManyFindMarks(
                    find_marks.marks.len(),
                ));
            }
            for (index, mark) in find_marks.marks.iter().enumerate() {
                if *mark > BRIDGE_FIND_OFFSET_MAX {
                    return Err(BridgeValidationError::FindMarkOffsetTooLarge {
                        index,
                        value: *mark,
                    });
                }
            }
            if find_marks.count > BRIDGE_FIND_COUNT_MAX {
                return Err(BridgeValidationError::FindCountTooLarge(find_marks.count));
            }
            Ok(())
        }
        BridgeEnvelope::KeyOffer(key_offer) => {
            validate_document_id(&key_offer.document_id)?;
            if key_offer.key.is_empty() {
                return Err(BridgeValidationError::KeyEmpty);
            }
            if key_offer.key.len() > BRIDGE_KEY_MAX_BYTES {
                return Err(BridgeValidationError::KeyTooLong {
                    bytes: key_offer.key.len(),
                });
            }
            if key_offer.code.is_empty() {
                return Err(BridgeValidationError::KeyCodeEmpty);
            }
            if key_offer.code.len() > BRIDGE_KEY_MAX_BYTES {
                return Err(BridgeValidationError::KeyCodeTooLong {
                    bytes: key_offer.code.len(),
                });
            }
            Ok(())
        }
        BridgeEnvelope::OpenerRequest(request) => {
            validate_document_id(&request.document_id)?;
            if request.value.is_empty() {
                return Err(BridgeValidationError::OpenerValueEmpty);
            }
            if request.value.len() > crate::card::CARD_BRIDGE_VALUE_MAX_BYTES {
                return Err(BridgeValidationError::OpenerValueTooLarge {
                    bytes: request.value.len(),
                });
            }
            if request.kind == BridgeOpenerKind::ExternalLink {
                validate_safe_http_url(&request.value)?;
            }
            Ok(())
        }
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

fn validate_request_id(request_id: &str) -> Result<(), BridgeValidationError> {
    if request_id.is_empty() {
        return Err(BridgeValidationError::RequestIdEmpty);
    }
    if request_id.len() > BRIDGE_REQUEST_ID_MAX_BYTES {
        return Err(BridgeValidationError::RequestIdTooLong {
            bytes: request_id.len(),
        });
    }
    Ok(())
}

fn validate_target_id(target_id: &str) -> Result<(), BridgeValidationError> {
    if target_id.is_empty() {
        return Err(BridgeValidationError::TargetIdEmpty);
    }
    if target_id.len() > DECLARED_ID_MAX_BYTES {
        return Err(BridgeValidationError::TargetIdTooLong {
            bytes: target_id.len(),
        });
    }
    Ok(())
}

fn validate_declared_surface(surface: &BridgeDeclaredSurface) -> Result<(), BridgeValidationError> {
    if surface.action_ids.len() > BRIDGE_MAX_ACTION_IDS {
        return Err(BridgeValidationError::TooManyActionIds(
            surface.action_ids.len(),
        ));
    }
    let mut action_ids = BTreeSet::new();
    for action_id in &surface.action_ids {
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
    if surface.questions.len() > crate::card::CARD_QUESTIONS_MAX {
        return Err(BridgeValidationError::TooManyQuestions(
            surface.questions.len(),
        ));
    }
    let mut questions = BTreeSet::new();
    for question in &surface.questions {
        if question.is_empty() {
            return Err(BridgeValidationError::QuestionEmpty);
        }
        if question.len() > BRIDGE_CONTROL_NAME_MAX_BYTES {
            return Err(BridgeValidationError::QuestionTooLong {
                bytes: question.len(),
            });
        }
        if !questions.insert(question.as_str()) {
            return Err(BridgeValidationError::DuplicateQuestion(question.clone()));
        }
    }
    if surface.reads.len() > BRIDGE_MAX_DECLARED_READS {
        return Err(BridgeValidationError::TooManyReads(surface.reads.len()));
    }
    let mut reads = BTreeSet::new();
    for read_id in &surface.reads {
        if read_id.is_empty() {
            return Err(BridgeValidationError::ReadIdEmpty);
        }
        if read_id.len() > DECLARED_ID_MAX_BYTES {
            return Err(BridgeValidationError::ReadIdTooLong {
                bytes: read_id.len(),
            });
        }
        if !reads.insert(read_id.as_str()) {
            return Err(BridgeValidationError::DuplicateReadId(read_id.clone()));
        }
    }
    if surface.expand_parts.len() > BRIDGE_MAX_EXPAND_PARTS {
        return Err(BridgeValidationError::TooManyExpandParts(
            surface.expand_parts.len(),
        ));
    }
    let mut expand_parts = BTreeSet::new();
    for part_id in &surface.expand_parts {
        if part_id.is_empty() {
            return Err(BridgeValidationError::ExpandPartIdEmpty);
        }
        if part_id.len() > DECLARED_ID_MAX_BYTES {
            return Err(BridgeValidationError::ExpandPartIdTooLong {
                bytes: part_id.len(),
            });
        }
        if !expand_parts.insert(part_id.as_str()) {
            return Err(BridgeValidationError::DuplicateExpandPartId(
                part_id.clone(),
            ));
        }
    }
    if surface.opener_artifacts.len() > BRIDGE_MAX_OPENER_ARTIFACTS {
        return Err(BridgeValidationError::TooManyOpenerArtifacts(
            surface.opener_artifacts.len(),
        ));
    }
    let mut opener_artifacts = BTreeSet::new();
    for artifact_id in &surface.opener_artifacts {
        if artifact_id.is_empty() {
            return Err(BridgeValidationError::OpenerArtifactEmpty);
        }
        if artifact_id.len() > DECLARED_ID_MAX_BYTES {
            return Err(BridgeValidationError::OpenerArtifactTooLong {
                bytes: artifact_id.len(),
            });
        }
        if !opener_artifacts.insert(artifact_id.as_str()) {
            return Err(BridgeValidationError::DuplicateOpenerArtifact(
                artifact_id.clone(),
            ));
        }
    }
    if surface.opener_external_links.len() > BRIDGE_MAX_OPENER_LINKS {
        return Err(BridgeValidationError::TooManyOpenerLinks(
            surface.opener_external_links.len(),
        ));
    }
    let mut opener_links = BTreeSet::new();
    for link in &surface.opener_external_links {
        if link.len() > crate::card::CARD_BRIDGE_VALUE_MAX_BYTES {
            return Err(BridgeValidationError::OpenerLinkTooLong { bytes: link.len() });
        }
        validate_safe_http_url(link)?;
        if !opener_links.insert(link.as_str()) {
            return Err(BridgeValidationError::DuplicateOpenerLink(link.clone()));
        }
    }
    Ok(())
}

fn validate_safe_http_url(value: &str) -> Result<(), BridgeValidationError> {
    let unsafe_url = || BridgeValidationError::UnsafeExternalLink(value.to_string());
    if value
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(unsafe_url());
    }
    let rest = if value
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        &value[7..]
    } else if value
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        &value[8..]
    } else {
        return Err(unsafe_url());
    };
    if rest.is_empty() || rest.starts_with('/') || rest.contains('\\') {
        return Err(unsafe_url());
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return Err(unsafe_url());
    }
    let host = if let Some(without_open) = authority.strip_prefix('[') {
        let Some(close) = without_open.find(']') else {
            return Err(unsafe_url());
        };
        if close == 0 {
            return Err(unsafe_url());
        }
        let after = &without_open[close + 1..];
        if !after.is_empty() && !after.starts_with(':') {
            return Err(unsafe_url());
        }
        &without_open[..close]
    } else {
        let mut segments = authority.split(':');
        let host = segments.next().unwrap_or("");
        if host.is_empty() {
            return Err(unsafe_url());
        }
        if segments.next().is_some() && segments.next().is_some() {
            return Err(unsafe_url());
        }
        host
    };
    if host.is_empty() {
        return Err(unsafe_url());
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
                    if entry.is_object() {
                        validate_nested_object(
                            entry,
                            &format!("init.{field}[{index}]"),
                            &["name", "value"],
                        )?;
                    }
                }
            }
        }
        if let Some(surface) = content.get("surface") {
            validate_nested_object(surface, "init.surface", SURFACE_REQUIRED)?;
        }
    }
    if tag == "collected"
        && let Some(Value::Array(entries)) = content.get("values")
    {
        for (index, entry) in entries.iter().enumerate() {
            if entry.is_object() {
                validate_nested_object(
                    entry,
                    &format!("collected.values[{index}]"),
                    &["name", "value"],
                )?;
            }
        }
    }

    let envelope: BridgeEnvelope = serde_json::from_value(Value::Object(object))
        .map_err(|error| BridgeValidationError::InvalidField(error.to_string()))?;
    validate_bridge_envelope(&envelope)?;
    Ok(envelope)
}

fn validate_nested_object(
    value: &Value,
    path: &str,
    required: &[&str],
) -> Result<(), BridgeValidationError> {
    let Value::Object(object) = value else {
        return Err(BridgeValidationError::InvalidField(format!(
            "{path} must be a JSON object"
        )));
    };
    for key in object.keys() {
        if !required.contains(&key.as_str()) {
            return Err(BridgeValidationError::UnknownNestedField {
                path: path.to_string(),
                field: key.clone(),
            });
        }
    }
    for field in required {
        if !object.contains_key(*field) {
            return Err(BridgeValidationError::MissingNestedField {
                path: path.to_string(),
                field: (*field).to_string(),
            });
        }
    }
    Ok(())
}
