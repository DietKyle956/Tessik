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
//! - Discriminated unions use adjacent `{type, content}` tagging; flat
//!   WebSocket frames dispatch on a top-level `kind` field without a content
//!   wrapper. Untagged enums and non-string map keys are not used.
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
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use typeshare::{U53, typeshare};

mod bridge;
pub use bridge::*;
mod card;
pub use card::*;
mod cutoff;
pub use cutoff::*;
mod frame;
pub use frame::*;
mod project;
pub use project::*;
mod repository;
pub use repository::*;
mod roles;
pub use roles::*;
mod session;
pub use session::*;
mod sub_mind;
pub use sub_mind::*;
mod usage;
pub use usage::*;

fn decode_frame_value<T, E>(value: serde_json::Value) -> Result<T, E>
where
    T: serde::de::DeserializeOwned,
    E: serde::de::Error,
{
    serde_json::from_value(value).map_err(E::custom)
}

/// Current protocol version as `major.minor.patch`.
pub const PROTOCOL_VERSION: &str = "1.0.0";

/// Durable event types shown in Activity.
///
/// Declared once in the contract; every other event type stays durable but
/// out of Activity. Later specs extend this list with their own event types.
pub const ACTIVITY_VISIBLE_EVENT_TYPES: &[&str] = &[
    EVENT_CARD_CREATED,
    EVENT_CARD_ANSWERED,
    EVENT_CARD_WITHDRAWN,
    EVENT_TURN_CUTOFF_OPENED,
    EVENT_TURN_CUTOFF_RESOLVED,
    EVENT_TURN_CUTOFF_DISMISSED,
];

/// HTTP request header carrying the client's `major.minor.patch` protocol version.
pub const PROTOCOL_VERSION_HEADER: &str = "X-Tessik-Protocol-Version";

/// WebSocket close code for a protocol major version mismatch.
pub const WS_CLOSE_PROTOCOL_INCOMPATIBLE: u16 = 4400;

/// WebSocket close code for failed View authentication.
pub const WS_CLOSE_UNAUTHORIZED: u16 = 4401;

/// WebSocket close code for a forbidden View origin or host.
pub const WS_CLOSE_FORBIDDEN: u16 = 4403;

/// Parse the major component of a strict `major.minor.patch` version string.
pub fn parse_protocol_major(version: &str) -> Option<u64> {
    let mut parts = version.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    let patch = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let major = parse_protocol_number(major)?;
    parse_protocol_number(minor)?;
    parse_protocol_number(patch)?;
    Some(major)
}

/// Returns whether `version` has the same protocol major as [`PROTOCOL_VERSION`].
pub fn protocol_major_matches(version: &str) -> bool {
    let Some(expected) = parse_protocol_major(PROTOCOL_VERSION) else {
        return false;
    };
    parse_protocol_major(version) == Some(expected)
}

fn parse_protocol_number(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    part.parse::<u64>().ok()
}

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
    UnsupportedTopic,
    SubscriptionLimit,
    RangeNotSatisfiable,
    Internal,
    RuntimeUnavailable,
    KeychainUnavailable,
    KeychainFailure,
    PersonalProjectLocked,
    MissingBranch,
}

/// Safe structured context carried beside a domain refusal's code and message.
///
/// Fields hold only safe structured identifiers such as repository IDs, branch
/// names, repo-relative project file paths, or request field names; they never
/// carry internal paths, bodies, prompts, tokens, or secrets (ADR 0003,
/// CODING_STANDARDS). Every field is optional and omitted from serialization
/// when unset so legacy error payloads remain byte-identical.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<EntityId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<ProviderVerification>,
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
    /// Optional safe structured details for domain refusals; absent entirely
    /// when unused so existing error payloads stay byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<ErrorDetails>,
}

/// Single error envelope used by HTTP errors and non-fatal WebSocket errors.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

/// Hub-level settings included in an authenticated snapshot.
///
/// New fields stay optional and defaulted on decode so older `"settings": {}`
/// payloads remain compatible (ADR 0003); snapshot projection still emits the
/// resolved roles, overrides, and provider status entries.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_roles: Option<ModelRoleAssignments>,
    #[serde(default)]
    pub model_role_overrides: ModelRoleOverrides,
    #[serde(default)]
    pub provider_status: Vec<ProviderStatus>,
}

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

/// Snapshot projection of a Session including derived pause state (ADR 0005).
///
/// `paused` is always equivalent to `openCutoff.isSome()`; pause derives from
/// an open `turn_cutoffs` row, never from a separate Session status. Nullable
/// `openCutoff` encodes as an explicit `null`, matching [`Card`].
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshot {
    pub id: EntityId,
    pub kind: SessionKind,
    pub paused: bool,
    pub open_cutoff: Option<TurnCutoff>,
}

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
    /// Nullable Repository reference; omitted when absent so legacy event
    /// payloads stay byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<EntityId>,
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

fn card_status_wire(status: CardStatus) -> &'static str {
    match status {
        CardStatus::Open => "open",
        CardStatus::Answered => "answered",
        CardStatus::Withdrawn => "withdrawn",
    }
}

fn compact_card_fields(
    card_id: &str,
    revision_id: &str,
    title: &str,
    status: CardStatus,
) -> BTreeMap<String, serde_json::Value> {
    let mut fields = BTreeMap::new();
    fields.insert(
        "cardId".to_string(),
        serde_json::Value::String(card_id.to_string()),
    );
    fields.insert(
        "revisionId".to_string(),
        serde_json::Value::String(revision_id.to_string()),
    );
    fields.insert(
        "title".to_string(),
        serde_json::Value::String(title.to_string()),
    );
    fields.insert(
        "status".to_string(),
        serde_json::Value::String(card_status_wire(status).to_string()),
    );
    fields
}

fn compact_turn_cutoff_fields(
    cutoff_id: &str,
    session_id: &str,
    kind: CutoffKind,
    status: TurnCutoffStatus,
) -> BTreeMap<String, serde_json::Value> {
    let mut fields = BTreeMap::new();
    fields.insert(
        "cutoffId".to_string(),
        serde_json::Value::String(cutoff_id.to_string()),
    );
    fields.insert(
        "sessionId".to_string(),
        serde_json::Value::String(session_id.to_string()),
    );
    fields.insert(
        "kind".to_string(),
        serde_json::Value::String(kind.as_str().to_string()),
    );
    fields.insert(
        "status".to_string(),
        serde_json::Value::String(status.as_str().to_string()),
    );
    fields
}

/// JSON number for one reported usage cost.
///
/// Non-finite floats are not JSON-representable; `serde_json` renders them as
/// `null` when serializing typed structs, and the flat payload mirrors that
/// representation. Tessik validates finiteness in `tessik-core` before any
/// usage row commits, so a well-formed caller never reaches this fallback.
fn usage_cost_value(cost: f64) -> serde_json::Value {
    serde_json::Number::from_f64(cost).map_or(serde_json::Value::Null, serde_json::Value::Number)
}

/// Flat-payload value for one reported usage token count.
fn usage_token_value(value: U53) -> serde_json::Value {
    serde_json::Value::from(u64::from(value))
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

    /// Creates the payload for a `model_role_changed` event.
    ///
    /// The payload always carries `role`; a set override adds `provider`,
    /// `modelId`, and `thinkingLevel`, while a cleared override carries only
    /// `role`.
    pub fn from_model_role_changed(payload: &ModelRoleChangedPayload) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "role".to_string(),
            serde_json::Value::String(payload.role.as_str().to_string()),
        );
        if let Some(provider) = payload.provider {
            fields.insert(
                "provider".to_string(),
                serde_json::Value::String(provider.as_str().to_string()),
            );
        }
        if let Some(model_id) = &payload.model_id {
            fields.insert(
                "modelId".to_string(),
                serde_json::Value::String(model_id.clone()),
            );
        }
        if let Some(thinking_level) = payload.thinking_level {
            fields.insert(
                "thinkingLevel".to_string(),
                serde_json::Value::String(thinking_level.as_str().to_string()),
            );
        }
        Self { fields }
    }

    /// Creates the payload for a `provider_status_changed` event.
    ///
    /// The payload carries the sanitized provider status fields only: the
    /// provider label, whether a key is configured, and the last verification
    /// result. Key material never enters the payload.
    pub fn from_provider_status_changed(payload: &ProviderStatusChangedPayload) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "provider".to_string(),
            serde_json::Value::String(payload.provider.as_str().to_string()),
        );
        fields.insert(
            "configured".to_string(),
            serde_json::Value::Bool(payload.configured),
        );
        fields.insert(
            "verification".to_string(),
            serde_json::Value::String(payload.verification.as_str().to_string()),
        );
        Self { fields }
    }

    /// Creates the payload for a `project_created` event.
    ///
    /// Creation facts only; the Project reference travels in the event's
    /// entity refs. Setup events stay out of Activity.
    pub fn from_project_created(payload: &ProjectCreatedPayload) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "key".to_string(),
            serde_json::Value::String(payload.key.clone()),
        );
        fields.insert(
            "name".to_string(),
            serde_json::Value::String(payload.name.clone()),
        );
        fields.insert(
            "kind".to_string(),
            serde_json::Value::String(payload.kind.as_str().to_string()),
        );
        fields.insert(
            "autonomy".to_string(),
            serde_json::Value::String(payload.autonomy.as_str().to_string()),
        );
        Self { fields }
    }

    /// Creates the payload for a `project_updated` event.
    ///
    /// Carries the current mutable state plus the immutable key; references
    /// travel in the event's entity refs.
    pub fn from_project_updated(payload: &ProjectUpdatedPayload) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "key".to_string(),
            serde_json::Value::String(payload.key.clone()),
        );
        fields.insert(
            "name".to_string(),
            serde_json::Value::String(payload.name.clone()),
        );
        fields.insert(
            "autonomy".to_string(),
            serde_json::Value::String(payload.autonomy.as_str().to_string()),
        );
        Self { fields }
    }

    /// Creates the payload for a `project_curved_binding_changed` event.
    ///
    /// A set binding carries both binding fields; a cleared binding omits
    /// them. References travel in the event's entity refs.
    pub fn from_project_curved_binding_changed(
        payload: &ProjectCurvedBindingChangedPayload,
    ) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "key".to_string(),
            serde_json::Value::String(payload.key.clone()),
        );
        if let Some(curved_base_url) = &payload.curved_base_url {
            fields.insert(
                "curvedBaseUrl".to_string(),
                serde_json::Value::String(curved_base_url.clone()),
            );
        }
        if let Some(curved_project_key) = &payload.curved_project_key {
            fields.insert(
                "curvedProjectKey".to_string(),
                serde_json::Value::String(curved_project_key.clone()),
            );
        }
        Self { fields }
    }

    /// Creates the payload for a `project_default_repo_changed` event.
    ///
    /// Carries the immutable key plus the new default Repository identifier;
    /// a cleared default omits `defaultRepoId`. References travel in the
    /// event's entity refs.
    pub fn from_project_default_repo_changed(payload: &ProjectDefaultRepoChangedPayload) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "key".to_string(),
            serde_json::Value::String(payload.key.clone()),
        );
        if let Some(default_repo_id) = &payload.default_repo_id {
            fields.insert(
                "defaultRepoId".to_string(),
                serde_json::Value::String(default_repo_id.clone()),
            );
        }
        Self { fields }
    }

    /// Creates the payload for a `repository_created` event.
    ///
    /// Creation facts only; Project and Repository references travel in the
    /// event's entity refs.
    pub fn from_repository_created(payload: &RepositoryCreatedPayload) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "name".to_string(),
            serde_json::Value::String(payload.name.clone()),
        );
        fields.insert(
            "kind".to_string(),
            serde_json::Value::String(payload.kind.as_str().to_string()),
        );
        fields.insert(
            "integrationBranch".to_string(),
            serde_json::Value::String(payload.integration_branch.clone()),
        );
        if let Some(release_branch) = &payload.release_branch {
            fields.insert(
                "releaseBranch".to_string(),
                serde_json::Value::String(release_branch.clone()),
            );
        }
        Self { fields }
    }

    /// Creates the payload for a `repository_updated` event.
    ///
    /// Carries the current mutable branch and name settings; references
    /// travel in the event's entity refs.
    pub fn from_repository_updated(payload: &RepositoryUpdatedPayload) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "name".to_string(),
            serde_json::Value::String(payload.name.clone()),
        );
        fields.insert(
            "integrationBranch".to_string(),
            serde_json::Value::String(payload.integration_branch.clone()),
        );
        if let Some(release_branch) = &payload.release_branch {
            fields.insert(
                "releaseBranch".to_string(),
                serde_json::Value::String(release_branch.clone()),
            );
        }
        Self { fields }
    }

    /// Creates the payload for a `repository_removed` event.
    ///
    /// Carries only the removed Repository name; references travel in the
    /// event's entity refs.
    pub fn from_repository_removed(payload: &RepositoryRemovedPayload) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "name".to_string(),
            serde_json::Value::String(payload.name.clone()),
        );
        Self { fields }
    }

    /// Creates the payload for a `usage_recorded` event.
    ///
    /// The payload carries the ledger row's attribution and measured facts.
    /// Absent message, purpose, reasoning, context, and cost values stay
    /// absent; a measured zero stays zero. Session, Project, Task, and Drone
    /// references travel in the event's entity refs, never in the payload.
    pub fn from_usage_recorded(payload: &UsageRecordedPayload) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "usageId".to_string(),
            serde_json::Value::String(payload.usage_id.clone()),
        );
        fields.insert(
            "role".to_string(),
            serde_json::Value::String(payload.role.as_str().to_string()),
        );
        fields.insert(
            "provider".to_string(),
            serde_json::Value::String(payload.provider.as_str().to_string()),
        );
        fields.insert(
            "modelId".to_string(),
            serde_json::Value::String(payload.model_id.clone()),
        );
        if let Some(message_id) = &payload.message_id {
            fields.insert(
                "messageId".to_string(),
                serde_json::Value::String(message_id.clone()),
            );
        }
        if let Some(purpose) = &payload.purpose {
            fields.insert(
                "purpose".to_string(),
                serde_json::Value::String(purpose.clone()),
            );
        }
        fields.insert(
            "inputTokens".to_string(),
            usage_token_value(payload.input_tokens),
        );
        fields.insert(
            "outputTokens".to_string(),
            usage_token_value(payload.output_tokens),
        );
        fields.insert(
            "cacheReadTokens".to_string(),
            usage_token_value(payload.cache_read_tokens),
        );
        fields.insert(
            "cacheWriteTokens".to_string(),
            usage_token_value(payload.cache_write_tokens),
        );
        fields.insert(
            "totalTokens".to_string(),
            usage_token_value(payload.total_tokens),
        );
        if let Some(reasoning_tokens) = payload.reasoning_tokens {
            fields.insert(
                "reasoningTokens".to_string(),
                usage_token_value(reasoning_tokens),
            );
        }
        if let Some(context_tokens) = payload.context_tokens {
            fields.insert(
                "contextTokens".to_string(),
                usage_token_value(context_tokens),
            );
        }
        if let Some(cost) = payload.cost_input_usd {
            fields.insert("costInputUsd".to_string(), usage_cost_value(cost));
        }
        if let Some(cost) = payload.cost_output_usd {
            fields.insert("costOutputUsd".to_string(), usage_cost_value(cost));
        }
        if let Some(cost) = payload.cost_cache_read_usd {
            fields.insert("costCacheReadUsd".to_string(), usage_cost_value(cost));
        }
        if let Some(cost) = payload.cost_cache_write_usd {
            fields.insert("costCacheWriteUsd".to_string(), usage_cost_value(cost));
        }
        if let Some(cost) = payload.cost_total_usd {
            fields.insert("costTotalUsd".to_string(), usage_cost_value(cost));
        }
        Self { fields }
    }

    /// Creates the payload for a `session_renewed` event.
    ///
    /// The payload carries the compact `previousSessionId`, `sessionId`, and
    /// `reason` fields plus `resumeFailure` only when a failed resume caused
    /// the renewal; prompts, worktree paths, and transcripts never travel in
    /// event payloads.
    pub fn from_session_renewed(payload: &SessionRenewedPayload) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "previousSessionId".to_string(),
            serde_json::Value::String(payload.previous_session_id.clone()),
        );
        fields.insert(
            "sessionId".to_string(),
            serde_json::Value::String(payload.session_id.clone()),
        );
        fields.insert(
            "reason".to_string(),
            serde_json::Value::String(payload.reason.as_str().to_string()),
        );
        if let Some(resume_failure) = payload.resume_failure {
            fields.insert(
                "resumeFailure".to_string(),
                serde_json::Value::String(resume_failure.as_str().to_string()),
            );
        }
        Self { fields }
    }

    /// Creates the payload for a `turn_cutoff_opened` event.
    ///
    /// The payload carries compact typed facts only: ids, kind, status, and
    /// the raw typed adapter failure fields. `errorMessage` prose, prompts,
    /// and transcript bodies never travel in event payloads.
    pub fn from_turn_cutoff_opened(payload: &TurnCutoffOpenedPayload) -> Self {
        let mut fields = compact_turn_cutoff_fields(
            &payload.cutoff_id,
            &payload.session_id,
            payload.kind,
            payload.status,
        );
        fields.insert(
            "stopReason".to_string(),
            serde_json::Value::String(payload.stop_reason.clone()),
        );
        if let Some(error_status) = payload.error_status {
            fields.insert(
                "errorStatus".to_string(),
                serde_json::Value::from(error_status),
            );
        }
        if let Some(error_id) = payload.error_id {
            fields.insert(
                "errorId".to_string(),
                serde_json::Value::from(u64::from(error_id)),
            );
        }
        if let Some(retryable) = payload.retryable {
            fields.insert("retryable".to_string(), serde_json::Value::Bool(retryable));
        }
        if let Some(failed_message_id) = &payload.failed_message_id {
            fields.insert(
                "failedMessageId".to_string(),
                serde_json::Value::String(failed_message_id.clone()),
            );
        }
        if let Some(card_id) = &payload.card_id {
            fields.insert(
                "cardId".to_string(),
                serde_json::Value::String(card_id.clone()),
            );
        }
        Self { fields }
    }

    /// Creates the payload for a `turn_cutoff_resolved` event.
    pub fn from_turn_cutoff_resolved(payload: &TurnCutoffResolvedPayload) -> Self {
        Self {
            fields: compact_turn_cutoff_fields(
                &payload.cutoff_id,
                &payload.session_id,
                payload.kind,
                payload.status,
            ),
        }
    }

    /// Creates the payload for a `turn_cutoff_dismissed` event.
    pub fn from_turn_cutoff_dismissed(payload: &TurnCutoffDismissedPayload) -> Self {
        Self {
            fields: compact_turn_cutoff_fields(
                &payload.cutoff_id,
                &payload.session_id,
                payload.kind,
                payload.status,
            ),
        }
    }

    /// Creates the payload for a `card_created` event.
    ///
    /// The payload carries only the compact `cardId`, `revisionId`, `title`,
    /// and `status` fields; bodies, actions, and evidence never travel in
    /// event payloads.
    pub fn from_card_created(payload: &CardCreatedPayload) -> Self {
        Self {
            fields: compact_card_fields(
                &payload.card_id,
                &payload.revision_id,
                &payload.title,
                payload.status,
            ),
        }
    }

    /// Creates the payload for a `card_revised` event.
    ///
    /// The payload carries only the compact `cardId`, `revisionId`, `title`,
    /// and `status` fields; bodies, actions, and evidence never travel in
    /// event payloads.
    pub fn from_card_revised(payload: &CardRevisedPayload) -> Self {
        Self {
            fields: compact_card_fields(
                &payload.card_id,
                &payload.revision_id,
                &payload.title,
                payload.status,
            ),
        }
    }

    /// Creates the payload for a `card_answered` event.
    ///
    /// The payload carries the compact `cardId`, `revisionId`, `actionId`,
    /// `resolutionId`, and `status` fields; question answers and effect
    /// results live in the Card resolution row.
    pub fn from_card_answered(payload: &CardAnsweredPayload) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "cardId".to_string(),
            serde_json::Value::String(payload.card_id.clone()),
        );
        fields.insert(
            "revisionId".to_string(),
            serde_json::Value::String(payload.revision_id.clone()),
        );
        fields.insert(
            "actionId".to_string(),
            serde_json::Value::String(payload.action_id.clone()),
        );
        fields.insert(
            "resolutionId".to_string(),
            serde_json::Value::String(payload.resolution_id.clone()),
        );
        fields.insert(
            "status".to_string(),
            serde_json::Value::String(card_status_wire(payload.status).to_string()),
        );
        Self { fields }
    }

    /// Creates the payload for a `card_withdrawn` event.
    ///
    /// The payload carries only the compact `cardId`, `revisionId`, `title`,
    /// and `status` fields; bodies, actions, and evidence never travel in
    /// event payloads.
    pub fn from_card_withdrawn(payload: &CardWithdrawnPayload) -> Self {
        Self {
            fields: compact_card_fields(
                &payload.card_id,
                &payload.revision_id,
                &payload.title,
                payload.status,
            ),
        }
    }

    /// Creates the payload for a `card_replied` event.
    ///
    /// The payload carries only the compact `cardId`, `messageId`, and
    /// `status` fields; message bodies and authors never travel in event
    /// payloads.
    pub fn from_card_replied(card_id: &str, message_id: &str, status: CardStatus) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "cardId".to_string(),
            serde_json::Value::String(card_id.to_string()),
        );
        fields.insert(
            "messageId".to_string(),
            serde_json::Value::String(message_id.to_string()),
        );
        fields.insert(
            "status".to_string(),
            serde_json::Value::String(card_status_wire(status).to_string()),
        );
        Self { fields }
    }

    /// Creates the payload for a `card_read` event.
    ///
    /// The payload carries only the compact `cardId` and `status` fields.
    pub fn from_card_read(card_id: &str, status: CardStatus) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(
            "cardId".to_string(),
            serde_json::Value::String(card_id.to_string()),
        );
        fields.insert(
            "status".to_string(),
            serde_json::Value::String(card_status_wire(status).to_string()),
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

/// Kind discriminator for client-to-Hub WebSocket frames.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientFrameKind {
    Hello,
    SubscribeStream,
    UnsubscribeStream,
}

/// Kind discriminator for Hub-to-client WebSocket frames.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerFrameKind {
    Welcome,
    Event,
    Error,
    ResyncRequired,
    Stream,
}

/// Reason the Hub requires a snapshot resync.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResyncReason {
    RecordMismatch,
    InvalidCursor,
    CursorOutOfRange,
    GapDetected,
}

/// Arbitrary JSON object payload carried by an ephemeral stream frame.
///
/// Stream payload schemas are defined by the subsystem specifications.
#[typeshare]
pub type StreamPayload = EventPayload;

/// Session stream topic wire shape used by generated TypeScript/Swift clients.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamTopicWire {
    pub kind: StreamTopicKind,
    pub session_id: EntityId,
}

/// Stream topic kind discriminator.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamTopicKind {
    Session,
}

/// Topic selected by `subscribe_stream`.
///
/// Serialized as a flat `{kind, ...}` object. The reserved `session` variant
/// requires a non-empty session entity id.
#[typeshare(serialized_as = "StreamTopicWire")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamTopic {
    Session {
        #[serde(rename = "sessionId")]
        session_id: EntityId,
    },
}

/// Client hello frame sent once after opening `/ws`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloFrame {
    pub after_seq: Sequence,
    pub kind: ClientFrameKind,
    pub protocol_version: String,
    pub record_id: EntityId,
}

/// Client frame requesting an ephemeral live stream subscription.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeStreamFrame {
    pub kind: ClientFrameKind,
    pub stream_id: EntityId,
    pub topic: StreamTopic,
}

/// Client frame cancelling an ephemeral live stream subscription.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeStreamFrame {
    pub kind: ClientFrameKind,
    pub stream_id: EntityId,
}

/// Hub welcome frame acknowledging a matching hello frame.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WelcomeFrame {
    pub kind: ServerFrameKind,
    pub protocol_version: String,
    pub record_id: EntityId,
    pub seq: Sequence,
}

/// Hub durable event frame.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventFrame {
    pub event: Event,
    pub kind: ServerFrameKind,
}

/// Hub non-fatal error frame.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorFrame {
    pub error: ErrorBody,
    pub kind: ServerFrameKind,
}

/// Hub frame requiring the View to refetch a snapshot and reconnect.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResyncRequiredFrame {
    pub kind: ServerFrameKind,
    pub reason: ResyncReason,
}

/// Hub ephemeral stream frame.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamFrame {
    pub kind: ServerFrameKind,
    pub payload: StreamPayload,
    pub stream_id: EntityId,
    pub stream_seq: Sequence,
}

/// Client-to-Hub WebSocket frame union.
///
/// Dispatches on the flat `kind` discriminator without wrapping frame fields
/// in `content`; individual frame structs are typeshared for TS and Swift
/// because typeshare requires adjacent `tag`/`content` tagging for algebraic
/// enums.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientFrame {
    Hello(HelloFrame),
    SubscribeStream(SubscribeStreamFrame),
    UnsubscribeStream(UnsubscribeStreamFrame),
}

impl Serialize for ClientFrame {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Hello(frame) => frame.serialize(serializer),
            Self::SubscribeStream(frame) => frame.serialize(serializer),
            Self::UnsubscribeStream(frame) => frame.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ClientFrame {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let kind = value
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| serde::de::Error::custom("missing or invalid frame kind"))?;
        match kind {
            "hello" => decode_frame_value(value).map(ClientFrame::Hello),
            "subscribe_stream" => decode_frame_value(value).map(ClientFrame::SubscribeStream),
            "unsubscribe_stream" => decode_frame_value(value).map(ClientFrame::UnsubscribeStream),
            other => Err(serde::de::Error::custom(format!(
                "unknown client frame kind: {other}"
            ))),
        }
    }
}

/// Hub-to-client WebSocket frame union.
///
/// Dispatches on the flat `kind` discriminator without wrapping frame fields
/// in `content`; individual frame structs are typeshared for TS and Swift
/// because typeshare requires adjacent `tag`/`content` tagging for algebraic
/// enums.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerFrame {
    Welcome(WelcomeFrame),
    Event(EventFrame),
    Error(ErrorFrame),
    ResyncRequired(ResyncRequiredFrame),
    Stream(StreamFrame),
}

impl Serialize for ServerFrame {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Welcome(frame) => frame.serialize(serializer),
            Self::Event(frame) => frame.serialize(serializer),
            Self::Error(frame) => frame.serialize(serializer),
            Self::ResyncRequired(frame) => frame.serialize(serializer),
            Self::Stream(frame) => frame.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ServerFrame {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let kind = value
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| serde::de::Error::custom("missing or invalid frame kind"))?;
        match kind {
            "welcome" => decode_frame_value(value).map(ServerFrame::Welcome),
            "event" => decode_frame_value(value).map(ServerFrame::Event),
            "error" => decode_frame_value(value).map(ServerFrame::Error),
            "resync_required" => decode_frame_value(value).map(ServerFrame::ResyncRequired),
            "stream" => decode_frame_value(value).map(ServerFrame::Stream),
            other => Err(serde::de::Error::custom(format!(
                "unknown server frame kind: {other}"
            ))),
        }
    }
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
    AnswerCard(AnswerCard),
    WithdrawCard(WithdrawCard),
    ReplyToCard(ReplyToCard),
    MarkCardRead(MarkCardRead),
    SetRoleOverride(SetRoleOverride),
    ClearRoleOverride(ClearRoleOverride),
    SaveProviderKey(SaveProviderKey),
    RemoveProviderKey(RemoveProviderKey),
    VerifyProviderKey(VerifyProviderKey),
    CreateProject(CreateProject),
    UpdateProject(UpdateProject),
    SetProjectCurvedBinding(SetProjectCurvedBinding),
    ClearProjectCurvedBinding(ClearProjectCurvedBinding),
    CreateRepository(CreateRepository),
    UpdateRepository(UpdateRepository),
    RemoveRepository(RemoveRepository),
    SetProjectDefaultRepo(SetProjectDefaultRepo),
}

/// Payload for changing the Hub's displayed name.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubNameSet {
    pub hub_name: String,
}

/// Payload for setting a per-role model override.
///
/// Wire fields stay raw strings so `tessik-core` validation returns typed
/// refusals for unknown roles, providers, and thinking levels.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetRoleOverride {
    /// Canonical role label.
    pub role: String,
    /// Canonical provider label.
    pub provider: String,
    /// Optional provider model id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Optional thinking level label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
}

/// Payload for clearing a per-role model override.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearRoleOverride {
    /// Canonical role label.
    pub role: String,
}

/// Payload for saving a provider API key.
///
/// The key is write-only request data: it is serialized on the request wire
/// but redacted from `Debug` output.
#[typeshare]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveProviderKey {
    /// Provider the key belongs to.
    pub provider: Provider,
    /// Raw API key value sent once to the Hub and stored in the OS keychain.
    pub key: String,
}

impl fmt::Debug for SaveProviderKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaveProviderKey")
            .field("provider", &self.provider)
            .field("key", &"[redacted]")
            .finish()
    }
}

impl Drop for SaveProviderKey {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.key.zeroize();
    }
}

/// Payload for removing a saved provider API key.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveProviderKey {
    /// Provider whose key is removed.
    pub provider: Provider,
}

/// Payload for re-verifying a saved provider API key.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyProviderKey {
    /// Provider whose saved key is verified.
    pub provider: Provider,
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
    CardAnswered(CardAnswered),
    CardWithdrawn(CardWithdrawn),
    CardReplied(CardReplied),
    CardRead(CardRead),
    RoleOverrideSet(RoleOverrideSet),
    RoleOverrideCleared(RoleOverrideCleared),
    ProviderKeySaved(ProviderStatus),
    ProviderKeyRemoved(ProviderStatus),
    ProviderKeyVerified(ProviderStatus),
    ProjectCreated(Project),
    ProjectUpdated(Project),
    ProjectCurvedBindingChanged(Project),
    RepositoryCreated(Repository),
    RepositoryUpdated(Repository),
    RepositoryRemoved(Repository),
    ProjectDefaultRepoChanged(Project),
}

/// Result of setting a per-role model override.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleOverrideSet {
    /// Resolved role slot that was set.
    pub role: ModelRole,
    /// Assignment applied to the role.
    pub assignment: RoleAssignment,
}

/// Result of clearing a per-role model override.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleOverrideCleared {
    /// Resolved role slot that was cleared.
    pub role: ModelRole,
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

/// Payload for the durable `model_role_changed` event.
///
/// A set override carries the resolved provider, model id, and thinking
/// level; a cleared override carries only the role.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRoleChangedPayload {
    /// Role slot whose override changed.
    pub role: ModelRole,
    /// Provider for a set override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    /// Model id for a set override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Thinking level for a set override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
}

/// Wire shape of the durable `model_role_changed` event.
///
/// The generic [`Event`] wire envelope carries the same flat payload fields;
/// this specialized type makes the event schema explicit for clients and
/// fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRoleChangedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: ModelRoleChangedPayload,
}

/// Wire event type string for the durable `model_role_changed` event.
pub const EVENT_MODEL_ROLE_CHANGED: &str = "model_role_changed";

/// Payload for the durable `provider_status_changed` event.
///
/// Carries only sanitized provider status fields; key values never appear.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatusChangedPayload {
    /// Provider whose key status changed.
    pub provider: Provider,
    /// Whether a key is present in the OS keychain.
    pub configured: bool,
    /// Last recorded verification result.
    pub verification: ProviderVerification,
}

/// Wire shape of the durable `provider_status_changed` event.
///
/// The generic [`Event`] wire envelope carries the same flat payload fields;
/// this specialized type makes the event schema explicit for clients and
/// fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatusChangedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: ProviderStatusChangedPayload,
}

/// Wire event type string for the durable `provider_status_changed` event.
pub const EVENT_PROVIDER_STATUS_CHANGED: &str = "provider_status_changed";
