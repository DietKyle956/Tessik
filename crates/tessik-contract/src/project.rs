//! Project wire types shared by the Hub, Views, CLI, and generated
//! TypeScript/Swift clients (ADR 0012, ADR 0002).
//!
//! A Project carries its immutable uppercase key, display name, locked-or-
//! standard kind, Project-scoped autonomy, nullable default repository
//! reference, timestamps, and optional Curved binding. Field names are
//! camelCase; enum wire values are snake_case. Nullable entity fields encode
//! as explicit `null` and decode tolerantly when absent, matching [`Card`]
//! and [`crate::EventRefs`]. Grammar and bounds validation lives in
//! `tessik-core`; these types stay wire-shaped.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use typeshare::typeshare;

use crate::{EntityId, EventActor, EventRefs, RepositorySummary, Sequence, Timestamp};

/// Immutable uppercase Project identifier wire alias.
///
/// The grammar `^[A-Z][A-Z0-9]{1,9}$` and the reserved `PERSONAL` key are
/// enforced by `tessik-core` validation, not by a newtype wire rejection.
#[typeshare]
pub type ProjectKey = String;

/// Whether a Project is the single locked personal workspace or a standard
/// Project that owns repositories, delivery settings, and bindings.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    /// The seeded, locked personal Project whose key is fixed `PERSONAL`.
    Personal,
    /// A Citizen-created Project with configurable delivery settings.
    Standard,
}

impl ProjectKind {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Standard => "standard",
        }
    }

    /// Parse a canonical wire label, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "personal" => Some(Self::Personal),
            "standard" => Some(Self::Standard),
            _ => None,
        }
    }
}

impl FromStr for ProjectKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown project kind: {value}"))
    }
}

/// Project-scoped delivery grant deciding which merges and promotions wait
/// for a Citizen Card (ADR 0012).
///
/// Prose spellings (`ask`, `local-merge`, `open-pr`) are documentation
/// vocabulary; the wire accepts only the canonical snake_case values below,
/// and `tessik-core` refuses any other raw payload spelling. The `open_pr`
/// default is applied by `tessik-core` when the payload omits autonomy.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutonomyLevel {
    /// Every feature merge and promotion waits for a consent Card.
    Ask,
    /// Accepted work merges locally without a pull request.
    LocalMerge,
    /// Accepted work opens or updates a pull request; the default level.
    OpenPr,
}

impl AutonomyLevel {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::LocalMerge => "local_merge",
            Self::OpenPr => "open_pr",
        }
    }

    /// Parse a canonical wire label, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ask" => Some(Self::Ask),
            "local_merge" => Some(Self::LocalMerge),
            "open_pr" => Some(Self::OpenPr),
            _ => None,
        }
    }
}

impl Default for AutonomyLevel {
    /// The ADR 0012 default delivery posture is `open-pr`.
    fn default() -> Self {
        Self::OpenPr
    }
}

impl FromStr for AutonomyLevel {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown autonomy level: {value}"))
    }
}

/// One Project row as exposed to authenticated reads and command results.
///
/// `key` is immutable once created and never reused. The personal Project is
/// locked to `kind: personal` and `autonomy: local_merge`; commands refuse
/// changes to its key, kind, autonomy, Curved binding, and default repository
/// with typed `personal_project_locked` refusals. `curvedBaseUrl` and
/// `curvedProjectKey` are `null` while the Project is unbound; tokens never
/// live on this row.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// Stable UUIDv7 identifier.
    pub id: EntityId,
    /// Immutable uppercase key matching the Project-key grammar.
    pub key: ProjectKey,
    /// Human-readable display name.
    pub name: String,
    /// Locked personal kind or standard kind.
    pub kind: ProjectKind,
    /// Project-scoped delivery grant; defaults to `open_pr`.
    pub autonomy: AutonomyLevel,
    /// Nullable default Repository reference; at most one per Project.
    #[serde(default)]
    pub default_repo_id: Option<EntityId>,
    /// RFC3339 UTC creation timestamp.
    pub created_at: Timestamp,
    /// RFC3339 UTC last-update timestamp.
    pub updated_at: Timestamp,
    /// HTTPS Curved origin normalized to its origin form, or `null`.
    #[serde(default)]
    pub curved_base_url: Option<String>,
    /// Curved project key matching the Project-key grammar, or `null`.
    #[serde(default)]
    pub curved_project_key: Option<ProjectKey>,
}

/// Authenticated full Project list returned by the projects read endpoint.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectsResponse {
    /// Every visible Project, ordered by the store.
    pub projects: Vec<Project>,
}

/// Snapshot projection of a Project exposing its non-secret facts.
///
/// Mirrors the [`Project`] read shape so Views render Projects without a
/// second fetch; Repository summaries extend this projection separately with
/// the repository subsystem specification without changing the snapshot
/// envelope.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSnapshot {
    /// Stable UUIDv7 identifier.
    pub id: EntityId,
    /// Immutable uppercase key matching the Project-key grammar.
    pub key: ProjectKey,
    /// Human-readable display name.
    pub name: String,
    /// Locked personal kind or standard kind.
    pub kind: ProjectKind,
    /// Project-scoped delivery grant.
    pub autonomy: AutonomyLevel,
    /// Nullable default Repository reference.
    #[serde(default)]
    pub default_repo_id: Option<EntityId>,
    /// RFC3339 UTC creation timestamp.
    pub created_at: Timestamp,
    /// RFC3339 UTC last-update timestamp.
    pub updated_at: Timestamp,
    /// HTTPS Curved origin normalized to its origin form, or `null`.
    #[serde(default)]
    pub curved_base_url: Option<String>,
    /// Curved project key matching the Project-key grammar, or `null`.
    #[serde(default)]
    pub curved_project_key: Option<ProjectKey>,
    /// Repository summaries owned by this Project; omits filesystem paths.
    #[serde(default)]
    pub repositories: Vec<RepositorySummary>,
}

/// Payload for creating a standard Project.
///
/// Wire fields stay raw strings so `tessik-core` validation returns typed
/// refusals for bad keys, names, and autonomy levels. The personal Project
/// is seeded once at startup and never created through this command, so the
/// payload carries no kind field; repository selection arrives with the
/// repository subsystem specification.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProject {
    /// Raw uppercase Project key candidate; grammar enforced by core.
    pub key: ProjectKey,
    /// Display name; non-emptiness enforced by core.
    pub name: String,
    /// Raw autonomy spelling; absent selects the `open_pr` default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autonomy: Option<String>,
}

/// Payload for updating a Project's mutable settings.
///
/// Key and kind are immutable and never appear here; default-repository and
/// repository changes belong to the repository subsystem specification.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProject {
    /// Target Project identifier.
    pub project_id: EntityId,
    /// Replacement display name; non-emptiness enforced by core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Replacement autonomy spelling; only canonical wire forms decode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autonomy: Option<String>,
}

/// Payload for setting a Project's Curved binding.
///
/// `curvedBaseUrl` stays a raw string; core requires an HTTPS URL and
/// normalizes it to its origin form before storage.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetProjectCurvedBinding {
    /// Target Project identifier.
    pub project_id: EntityId,
    /// Raw HTTPS base URL; core normalizes it to an origin.
    pub curved_base_url: String,
    /// Curved project key matching the Project-key grammar.
    pub curved_project_key: ProjectKey,
}

/// Payload for clearing a Project's Curved binding.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearProjectCurvedBinding {
    /// Target Project identifier.
    pub project_id: EntityId,
}

/// Payload for the durable `project_created` event.
///
/// Carries the creation facts only; the Project reference travels in the
/// event's entity refs. The startup seed emits `kind: personal`; commands
/// only create standard Projects. This timeline-only setup event stays out
/// of Activity.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCreatedPayload {
    /// Immutable key of the created Project.
    pub key: ProjectKey,
    /// Display name of the created Project.
    pub name: String,
    /// Kind of the created Project.
    pub kind: ProjectKind,
    /// Autonomy the Project started with.
    pub autonomy: AutonomyLevel,
}

/// Wire shape of the durable `project_created` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields; this specialized type makes the event schema explicit for clients
/// and fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCreatedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: ProjectCreatedPayload,
}

/// Wire event type string for the durable `project_created` event.
pub const EVENT_PROJECT_CREATED: &str = "project_created";

/// Payload for the durable `project_updated` event.
///
/// Carries the current name and autonomy after the mutation plus the
/// immutable key for readability; references travel in the event's entity
/// refs. This timeline-only setup event stays out of Activity.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUpdatedPayload {
    /// Immutable key of the updated Project.
    pub key: ProjectKey,
    /// Current display name after the update.
    pub name: String,
    /// Current autonomy after the update.
    pub autonomy: AutonomyLevel,
}

/// Wire shape of the durable `project_updated` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields; this specialized type makes the event schema explicit for clients
/// and fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUpdatedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: ProjectUpdatedPayload,
}

/// Wire event type string for the durable `project_updated` event.
pub const EVENT_PROJECT_UPDATED: &str = "project_updated";

/// Payload for the durable `project_curved_binding_changed` event.
///
/// A set binding carries both binding values; a cleared binding omits them,
/// matching the cleared `model_role_changed` convention. References travel
/// in the event's entity refs. This timeline-only setup event stays out of
/// Activity.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCurvedBindingChangedPayload {
    /// Immutable key of the affected Project.
    pub key: ProjectKey,
    /// Normalized HTTPS origin when bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curved_base_url: Option<String>,
    /// Curved project key when bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curved_project_key: Option<ProjectKey>,
}

/// Wire shape of the durable `project_curved_binding_changed` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields; this specialized type makes the event schema explicit for clients
/// and fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCurvedBindingChangedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: ProjectCurvedBindingChangedPayload,
}

/// Wire event type string for the durable `project_curved_binding_changed` event.
pub const EVENT_PROJECT_CURVED_BINDING_CHANGED: &str = "project_curved_binding_changed";

/// Payload for the durable `project_default_repo_changed` event.
///
/// Carries the Project key plus the new default Repository reference; a
/// cleared default omits `defaultRepoId`. References travel in the event's
/// entity refs. This timeline-only setup event stays out of Activity.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDefaultRepoChangedPayload {
    /// Immutable key of the affected Project.
    pub key: ProjectKey,
    /// New default Repository identifier, omitted when cleared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_repo_id: Option<EntityId>,
}

/// Wire shape of the durable `project_default_repo_changed` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields; this specialized type makes the event schema explicit for clients
/// and fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDefaultRepoChangedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: ProjectDefaultRepoChangedPayload,
}

/// Wire event type string for the durable `project_default_repo_changed` event.
pub const EVENT_PROJECT_DEFAULT_REPO_CHANGED: &str = "project_default_repo_changed";
