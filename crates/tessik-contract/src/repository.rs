//! Repository wire types shared by the Hub, Views, CLI, and generated
//! TypeScript/Swift clients (ADR 0012, ADR 0008, ADR 0003).
//!
//! A Repository belongs to exactly one Project and carries its immutable
//! kind/source identity plus mutable branch, check, required-check, and
//! risky-path policy. Field names are camelCase; enum wire values are
//! snake_case. On read shapes, optional GitHub source fields and `local_path`
//! are omitted when absent, while `release_branch` serializes as explicit
//! `null` when unset; the update payload treats an omitted or `null`
//! `releaseBranch` as clearing the release branch. Grammar and bounds
//! validation lives in `tessik-core`; these types stay wire-shaped.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use typeshare::typeshare;

use crate::{EntityId, EventActor, EventRefs, Sequence, Timestamp};

/// Branch name wire alias.
///
/// Branch-name grammar is enforced by `tessik-core` validation, not by a
/// newtype wire rejection.
#[typeshare]
pub type BranchName = String;

/// Repository-relative POSIX glob pattern wire alias for risky paths.
///
/// Glob grammar and bounds are enforced by `tessik-core` validation.
#[typeshare]
pub type RiskyPathGlob = String;

/// Whether a Repository is a local-only source or a GitHub-backed source.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepositoryKind {
    /// Local-only Repository using a user-supplied or app-managed local path.
    Local,
    /// GitHub-backed Repository with eager Hub-managed clone setup.
    Github,
}

impl RepositoryKind {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Github => "github",
        }
    }

    /// Parse a canonical wire label, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "local" => Some(Self::Local),
            "github" => Some(Self::Github),
            _ => None,
        }
    }
}

impl fmt::Display for RepositoryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RepositoryKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown repository kind: {value}"))
    }
}

/// One configured local check command associated with a Repository.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoCheck {
    /// Display and gate name; unique within a Repository.
    pub name: String,
    /// Shell command the Hub runs for this check.
    pub command: String,
}

/// One Repository row as exposed to authenticated reads and command results.
///
/// `project_id`, `kind`, GitHub source identity, and local source path are
/// immutable in V1; changing a source means remove and re-add. `githubSlug`,
/// `githubRemoteUrl`, and `localPath` are omitted when absent so local and
/// GitHub rows stay narrow on the wire; `releaseBranch` carries explicit
/// `null` when no release branch is configured.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    /// Stable UUIDv7 identifier.
    pub id: EntityId,
    /// Owning Project identifier; immutable in V1.
    pub project_id: EntityId,
    /// Display name; unique within the Project.
    pub name: String,
    /// Local-only or GitHub-backed kind; immutable in V1.
    pub kind: RepositoryKind,
    /// Nullable GitHub `owner/repo` slug for GitHub Repositories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_slug: Option<String>,
    /// Nullable canonical GitHub remote URL for GitHub Repositories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_remote_url: Option<String>,
    /// Nullable local source path for local Repositories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_path: Option<String>,
    /// Integration branch; defaults to `working`.
    pub integration_branch: BranchName,
    /// Nullable release branch; local default null, GitHub default `main`.
    #[serde(default)]
    pub release_branch: Option<String>,
    /// Configured local check commands.
    pub checks: Vec<RepoCheck>,
    /// GitHub required check names that gate merges when green.
    pub github_required_checks: Vec<String>,
    /// Repository-relative risky-path globs.
    pub risky_paths: Vec<RiskyPathGlob>,
}

/// Snapshot projection of a Repository exposing its non-secret facts.
///
/// Mirrors the [`Repository`] read shape except filesystem paths are omitted:
/// snapshots never carry `localPath`. Policy lists and optional GitHub fields
/// remain, with absent GitHub fields omitted.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositorySummary {
    /// Stable UUIDv7 identifier.
    pub id: EntityId,
    /// Owning Project identifier.
    pub project_id: EntityId,
    /// Display name.
    pub name: String,
    /// Local-only or GitHub-backed kind.
    pub kind: RepositoryKind,
    /// Nullable GitHub `owner/repo` slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_slug: Option<String>,
    /// Nullable canonical GitHub remote URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_remote_url: Option<String>,
    /// Integration branch.
    pub integration_branch: BranchName,
    /// Nullable release branch.
    #[serde(default)]
    pub release_branch: Option<String>,
    /// Configured local check commands.
    pub checks: Vec<RepoCheck>,
    /// GitHub required check names.
    pub github_required_checks: Vec<String>,
    /// Repository-relative risky-path globs.
    pub risky_paths: Vec<RiskyPathGlob>,
}

/// Flat detail projection returned by `GET /api/repositories/{repoId}`.
///
/// Carries the same flat fields as [`Repository`], including `localPath` only
/// for local-kind Repositories. Later snapshot metadata and effective-policy
/// fields extend this type additively without changing the detail envelope.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryDetail {
    /// Stable UUIDv7 identifier.
    pub id: EntityId,
    /// Owning Project identifier.
    pub project_id: EntityId,
    /// Display name.
    pub name: String,
    /// Local-only or GitHub-backed kind.
    pub kind: RepositoryKind,
    /// Nullable GitHub `owner/repo` slug for GitHub Repositories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_slug: Option<String>,
    /// Nullable canonical GitHub remote URL for GitHub Repositories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_remote_url: Option<String>,
    /// Nullable local source path for local Repositories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_path: Option<String>,
    /// Integration branch.
    pub integration_branch: BranchName,
    /// Nullable release branch.
    #[serde(default)]
    pub release_branch: Option<String>,
    /// Configured local check commands.
    pub checks: Vec<RepoCheck>,
    /// GitHub required check names.
    pub github_required_checks: Vec<String>,
    /// Repository-relative risky-path globs.
    pub risky_paths: Vec<RiskyPathGlob>,
}

/// Authenticated Repository list returned by the repositories read endpoint.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoriesResponse {
    /// Every visible Repository, ordered by the store.
    pub repositories: Vec<Repository>,
}

/// Payload for creating a Repository.
///
/// Wire fields stay raw so `tessik-core` validation returns typed refusals
/// for bad names, paths, branches, and policy lists. Optional fields stay
/// absent on the wire so core applies defaults and empty lists.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRepository {
    /// Owning Project identifier.
    pub project_id: EntityId,
    /// Display name; non-emptiness enforced by core.
    pub name: String,
    /// Repository kind; GitHub kind is refused while disabled.
    pub kind: RepositoryKind,
    /// Nullable GitHub `owner/repo` slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_slug: Option<String>,
    /// Nullable canonical GitHub remote URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_remote_url: Option<String>,
    /// Nullable local source path for local Repositories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_path: Option<String>,
    /// Integration branch; absent selects the `working` default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integration_branch: Option<String>,
    /// Nullable optional release branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_branch: Option<String>,
    /// Local check commands; absent defaults to empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<Vec<RepoCheck>>,
    /// GitHub required check names; absent defaults to empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_required_checks: Option<Vec<String>>,
    /// Risky-path globs; absent defaults to empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risky_paths: Option<Vec<RiskyPathGlob>>,
}

/// Payload for updating a Repository's mutable settings.
///
/// Full replacement of name, branches, and policy lists. `name`,
/// `integrationBranch`, `checks`, `githubRequiredChecks`, and `riskyPaths`
/// are required and replace their stored values wholesale. `releaseBranch`
/// is optional: an omitted key or explicit `null` both deserialize to `None`
/// and clear the release branch; the TypeScript and Swift decoders treat an
/// absent key as `null`. Kind, Project ownership, GitHub source identity, and
/// local source path are immutable and never appear here.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRepository {
    /// Target Repository identifier.
    pub repo_id: EntityId,
    /// Replacement display name; non-emptiness enforced by core.
    pub name: String,
    /// Replacement integration branch.
    pub integration_branch: String,
    /// Replacement release branch; omitted or explicit `null` clears it.
    #[serde(default)]
    pub release_branch: Option<String>,
    /// Replacement local check commands.
    pub checks: Vec<RepoCheck>,
    /// Replacement GitHub required check names.
    pub github_required_checks: Vec<String>,
    /// Replacement risky-path globs.
    pub risky_paths: Vec<RiskyPathGlob>,
}

/// Payload for removing a Repository.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveRepository {
    /// Target Repository identifier.
    pub repo_id: EntityId,
}

/// Payload for setting or clearing a Project's default Repository.
///
/// An absent `repoId` clears the default.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetProjectDefaultRepo {
    /// Target Project identifier.
    pub project_id: EntityId,
    /// Repository to make the Project default; absent clears the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<EntityId>,
}

/// Payload for the durable `repository_created` event.
///
/// Carries creation facts only; Project and Repository references travel in
/// the event's entity refs. This timeline-only setup event stays out of
/// Activity.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryCreatedPayload {
    /// Name of the created Repository.
    pub name: String,
    /// Kind of the created Repository.
    pub kind: RepositoryKind,
    /// Integration branch the Repository started with.
    pub integration_branch: BranchName,
    /// Nullable release branch, omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_branch: Option<String>,
}

/// Wire shape of the durable `repository_created` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields; this specialized type makes the event schema explicit for clients
/// and fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryCreatedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: RepositoryCreatedPayload,
}

/// Wire event type string for the durable `repository_created` event.
pub const EVENT_REPOSITORY_CREATED: &str = "repository_created";

/// Payload for the durable `repository_updated` event.
///
/// Carries the current mutable settings after the replacement; references
/// travel in the event's entity refs. This timeline-only setup event stays
/// out of Activity.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryUpdatedPayload {
    /// Current display name after the update.
    pub name: String,
    /// Current integration branch after the update.
    pub integration_branch: BranchName,
    /// Current nullable release branch, omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_branch: Option<String>,
}

/// Wire shape of the durable `repository_updated` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields; this specialized type makes the event schema explicit for clients
/// and fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryUpdatedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: RepositoryUpdatedPayload,
}

/// Wire event type string for the durable `repository_updated` event.
pub const EVENT_REPOSITORY_UPDATED: &str = "repository_updated";

/// Payload for the durable `repository_removed` event.
///
/// Carries the removed Repository name; references travel in the event's
/// entity refs. This timeline-only setup event stays out of Activity.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryRemovedPayload {
    /// Name of the removed Repository.
    pub name: String,
}

/// Wire shape of the durable `repository_removed` event.
///
/// The generic [`crate::Event`] wire envelope carries the same flat payload
/// fields; this specialized type makes the event schema explicit for clients
/// and fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryRemovedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: RepositoryRemovedPayload,
}

/// Wire event type string for the durable `repository_removed` event.
pub const EVENT_REPOSITORY_REMOVED: &str = "repository_removed";
