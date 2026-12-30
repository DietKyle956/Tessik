//! Pure Repository validation (ADR 0012, ADR 0008).
//!
//! Clock-free, filesystem-free, network-free validators for the Repository
//! command surface: branch-name and risky-path glob grammar, local check and
//! required-check uniqueness, policy-list bounds, local-kind source checks,
//! and the personal-Project lock. Refusals carry stable contract error codes
//! and safe structured details; messages never echo user input, branch
//! names, or filesystem paths (CODING_STANDARDS). Store-level membership,
//! uniqueness, and default-reference checks, plus Hub-level filesystem and
//! git branch verification, remain outside this pure layer.

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

use tessik_contract::{
    CreateRepository, EntityId, ErrorCode, ErrorDetails, ProjectKind, Repository, RepositoryKind,
    UpdateRepository,
};
use uuid::Uuid;

/// Maximum configured local checks per Repository.
pub const MAX_CHECKS: usize = 32;

/// Maximum GitHub required check names per Repository.
pub const MAX_REQUIRED_CHECKS: usize = 32;

/// Maximum risky-path globs per Repository.
pub const MAX_RISKY_PATHS: usize = 64;

/// Generate a new Repository identifier as a lowercase UUIDv7 string.
pub fn new_repository_id() -> EntityId {
    Uuid::now_v7().to_string()
}

/// Typed refusal from a Repository validator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryValidationError {
    /// An enumerated mutation targeted the locked personal Project.
    PersonalProjectLocked {
        /// Machine-readable token of the refused setting.
        field: &'static str,
    },
    /// The name was empty or whitespace-only.
    NameEmpty,
    /// The Repository kind is not supported in this release.
    KindUnsupported,
    /// A local Repository omitted its source path.
    LocalPathRequired,
    /// The local source path was not absolute.
    LocalPathNotAbsolute,
    /// The local source path does not exist (Hub filesystem check).
    LocalPathNotFound,
    /// The local source path is not a git repository (Hub filesystem check).
    LocalPathNotGitRepository,
    /// The integration branch violated the branch-name grammar.
    IntegrationBranchInvalid,
    /// The release branch violated the branch-name grammar.
    ReleaseBranchInvalid,
    /// Integration and release branches named the same ref.
    BranchesMustDiffer,
    /// A required branch does not exist as a local or origin ref.
    MissingBranch {
        /// Repository whose branch was missing.
        repo_id: EntityId,
        /// Missing branch name.
        branch: String,
    },
    /// A local check name was empty or whitespace-only.
    CheckNameEmpty,
    /// A local check command was empty or whitespace-only.
    CheckCommandEmpty,
    /// Two local checks shared a name.
    CheckNameDuplicate,
    /// More local checks than [`MAX_CHECKS`] were supplied.
    TooManyChecks,
    /// A required check name was empty or whitespace-only.
    RequiredCheckEmpty,
    /// Two required check names were identical.
    RequiredCheckDuplicate,
    /// More required check names than [`MAX_REQUIRED_CHECKS`] were supplied.
    TooManyRequiredChecks,
    /// A risky-path glob violated the repository-relative grammar.
    RiskyPathInvalid,
    /// More risky-path globs than [`MAX_RISKY_PATHS`] were supplied.
    TooManyRiskyPaths,
    /// The default Repository does not belong to the target Project.
    DefaultRepoNotInProject,
    /// The target Repository is the Project default and cannot be removed.
    RepositoryIsDefault {
        /// Repository that is still the Project default.
        repo_id: EntityId,
    },
    /// A local Repository supplied a GitHub owner/repo slug.
    GitHubSlugUnexpected,
    /// A local Repository supplied a GitHub remote URL.
    GitHubRemoteUrlUnexpected,
}

impl RepositoryValidationError {
    /// Stable contract error code for this refusal.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::PersonalProjectLocked { .. } => ErrorCode::PersonalProjectLocked,
            Self::MissingBranch { .. } => ErrorCode::MissingBranch,
            Self::RepositoryIsDefault { .. } => ErrorCode::Conflict,
            _ => ErrorCode::InvalidCommand,
        }
    }

    /// Safe structured field token identifying what was refused, if any.
    pub fn field(&self) -> Option<&'static str> {
        match self {
            Self::PersonalProjectLocked { field } => Some(field),
            Self::NameEmpty => Some("name"),
            Self::KindUnsupported => Some("kind"),
            Self::LocalPathRequired
            | Self::LocalPathNotAbsolute
            | Self::LocalPathNotFound
            | Self::LocalPathNotGitRepository => Some("localPath"),
            Self::IntegrationBranchInvalid => Some("integrationBranch"),
            Self::ReleaseBranchInvalid | Self::BranchesMustDiffer => Some("releaseBranch"),
            Self::MissingBranch { .. } => None,
            Self::CheckNameEmpty
            | Self::CheckCommandEmpty
            | Self::CheckNameDuplicate
            | Self::TooManyChecks => Some("checks"),
            Self::RequiredCheckEmpty
            | Self::RequiredCheckDuplicate
            | Self::TooManyRequiredChecks => Some("githubRequiredChecks"),
            Self::RiskyPathInvalid | Self::TooManyRiskyPaths => Some("riskyPaths"),
            Self::DefaultRepoNotInProject | Self::RepositoryIsDefault { .. } => {
                Some("defaultRepoId")
            }
            Self::GitHubSlugUnexpected => Some("githubSlug"),
            Self::GitHubRemoteUrlUnexpected => Some("githubRemoteUrl"),
        }
    }

    /// Safe structured details for the contract `ErrorBody.details` slot.
    pub fn details(&self) -> Option<ErrorDetails> {
        match self {
            Self::MissingBranch { repo_id, branch } => Some(ErrorDetails {
                repo_id: Some(repo_id.clone()),
                branch: Some(branch.clone()),
                ..ErrorDetails::default()
            }),
            Self::RepositoryIsDefault { repo_id } => Some(ErrorDetails {
                repo_id: Some(repo_id.clone()),
                field: Some("defaultRepoId".to_string()),
                ..ErrorDetails::default()
            }),
            _ => self.field().map(|field| ErrorDetails {
                field: Some(field.to_string()),
                ..ErrorDetails::default()
            }),
        }
    }

    /// Human-readable safe message. Never echoes user input, branch names,
    /// internal paths, bodies, prompts, tokens, or secrets.
    pub fn message(&self) -> &'static str {
        match self {
            Self::PersonalProjectLocked { .. } => "personal project is locked",
            Self::NameEmpty => "repository name must not be empty",
            Self::KindUnsupported => "repository kind is not supported",
            Self::LocalPathRequired => "local repository requires a local path",
            Self::LocalPathNotAbsolute => "local path must be absolute",
            Self::LocalPathNotFound => "local path does not exist",
            Self::LocalPathNotGitRepository => "local path is not a git repository",
            Self::IntegrationBranchInvalid => "integration branch is not a valid branch name",
            Self::ReleaseBranchInvalid => "release branch is not a valid branch name",
            Self::BranchesMustDiffer => "integration and release branches must differ",
            Self::MissingBranch { .. } => "branch does not exist",
            Self::CheckNameEmpty => "check name must not be empty",
            Self::CheckCommandEmpty => "check command must not be empty",
            Self::CheckNameDuplicate => "check names must be unique",
            Self::TooManyChecks => "too many checks",
            Self::RequiredCheckEmpty => "required check name must not be empty",
            Self::RequiredCheckDuplicate => "required check names must be unique",
            Self::TooManyRequiredChecks => "too many required checks",
            Self::RiskyPathInvalid => "risky path must be a relative glob",
            Self::TooManyRiskyPaths => "too many risky paths",
            Self::DefaultRepoNotInProject => "default repository must belong to the project",
            Self::RepositoryIsDefault { .. } => "repository is the project default",
            Self::GitHubSlugUnexpected => "local repository must not set a github slug",
            Self::GitHubRemoteUrlUnexpected => "local repository must not set a github remote URL",
        }
    }
}

impl fmt::Display for RepositoryValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for RepositoryValidationError {}

/// Validated inputs ready for a store insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedNewRepository {
    /// Stable Repository identifier supplied by the caller.
    pub id: EntityId,
    /// Owning Project identifier.
    pub project_id: EntityId,
    /// Display name exactly as supplied.
    pub name: String,
    /// Validated Repository kind.
    pub kind: RepositoryKind,
    /// Nullable GitHub `owner/repo` slug.
    pub github_slug: Option<String>,
    /// Nullable canonical GitHub remote URL.
    pub github_remote_url: Option<String>,
    /// Local source path for a local Repository.
    pub local_path: Option<String>,
    /// Validated integration branch, defaulted to `working` when absent.
    pub integration_branch: String,
    /// Validated nullable release branch.
    pub release_branch: Option<String>,
    /// Validated local check commands.
    pub checks: Vec<tessik_contract::RepoCheck>,
    /// Validated GitHub required check names.
    pub github_required_checks: Vec<String>,
    /// Validated risky-path globs.
    pub risky_paths: Vec<tessik_contract::RiskyPathGlob>,
}

/// Validated mutable fields of a Repository update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedRepositoryUpdate {
    /// Target Repository identifier.
    pub repo_id: EntityId,
    /// Replacement display name exactly as supplied.
    pub name: String,
    /// Replacement integration branch.
    pub integration_branch: String,
    /// Replacement nullable release branch.
    pub release_branch: Option<String>,
    /// Replacement local check commands.
    pub checks: Vec<tessik_contract::RepoCheck>,
    /// Replacement GitHub required check names.
    pub github_required_checks: Vec<String>,
    /// Replacement risky-path globs.
    pub risky_paths: Vec<tessik_contract::RiskyPathGlob>,
}

/// Whether a branch name satisfies the wire grammar shared by integration
/// and release branches.
///
/// Rejects empty names, leading `-`, control characters, spaces and any
/// whitespace, `~ ^ : ? * [ \`, `..`, `@{`, trailing `.lock`, leading or
/// trailing `/`, an exact `.`, and the `refs/heads/` prefix.
pub fn validate_branch_name(value: &str) -> bool {
    if value.is_empty()
        || value.starts_with('-')
        || value.starts_with('/')
        || value.ends_with('/')
        || value == "."
        || value.ends_with(".lock")
        || value.starts_with("refs/heads/")
        || value.contains("..")
        || value.contains("@{")
    {
        return false;
    }
    !value.chars().any(|c| {
        c.is_control() || c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    })
}

/// Whether a risky-path glob satisfies the repository-relative POSIX glob
/// grammar.
///
/// Supports literal segments, `*`, whole-segment `**`, and `?`. Rejects empty
/// values, absolute or empty/dot segments, `..`, backslash, NUL/newline and
/// other control characters, and `**` mixed into a non-`**` segment.
pub fn validate_risky_glob(value: &str) -> bool {
    if value.is_empty()
        || value.starts_with('/')
        || value.ends_with('/')
        || value.contains("..")
        || value.chars().any(|c| c.is_control() || c == '\\')
    {
        return false;
    }
    value.split('/').all(|segment| {
        if segment.is_empty() || segment == "." || segment == ".." {
            return false;
        }
        !(segment.contains("**") && segment != "**")
    })
}

/// Validate local check entries: non-empty names and commands, unique names,
/// and the [`MAX_CHECKS`] bound.
pub fn validate_checks(
    checks: &[tessik_contract::RepoCheck],
) -> Result<(), RepositoryValidationError> {
    if checks.len() > MAX_CHECKS {
        return Err(RepositoryValidationError::TooManyChecks);
    }
    let mut names = BTreeSet::new();
    for check in checks {
        if check.name.trim().is_empty() {
            return Err(RepositoryValidationError::CheckNameEmpty);
        }
        if check.command.trim().is_empty() {
            return Err(RepositoryValidationError::CheckCommandEmpty);
        }
        if !names.insert(check.name.as_str()) {
            return Err(RepositoryValidationError::CheckNameDuplicate);
        }
    }
    Ok(())
}

/// Validate GitHub required check names: non-empty, unique, and bounded by
/// [`MAX_REQUIRED_CHECKS`].
pub fn validate_required_checks(names: &[String]) -> Result<(), RepositoryValidationError> {
    if names.len() > MAX_REQUIRED_CHECKS {
        return Err(RepositoryValidationError::TooManyRequiredChecks);
    }
    let mut seen = BTreeSet::new();
    for name in names {
        if name.trim().is_empty() {
            return Err(RepositoryValidationError::RequiredCheckEmpty);
        }
        if !seen.insert(name.as_str()) {
            return Err(RepositoryValidationError::RequiredCheckDuplicate);
        }
    }
    Ok(())
}

/// Validate risky-path glob entries and the [`MAX_RISKY_PATHS`] bound.
pub fn validate_risky_paths(
    paths: &[tessik_contract::RiskyPathGlob],
) -> Result<(), RepositoryValidationError> {
    if paths.len() > MAX_RISKY_PATHS {
        return Err(RepositoryValidationError::TooManyRiskyPaths);
    }
    for path in paths {
        if !validate_risky_glob(path) {
            return Err(RepositoryValidationError::RiskyPathInvalid);
        }
    }
    Ok(())
}

/// Validate a `create_repository` payload against the owning Project kind.
///
/// Personal Projects are locked with field `repository`; GitHub kind is
/// refused while disabled; local Repositories require an absolute path and
/// reject GitHub source fields. Integration branch defaults to `working`,
/// release branch is optional and must differ, and policy lists default to
/// empty and run the shared validators. Filesystem existence and git-ref
/// checks belong to the Hub.
pub fn validate_create_repository(
    project_kind: ProjectKind,
    id: EntityId,
    input: &CreateRepository,
) -> Result<ValidatedNewRepository, RepositoryValidationError> {
    if project_kind == ProjectKind::Personal {
        return Err(RepositoryValidationError::PersonalProjectLocked {
            field: "repository",
        });
    }
    match input.kind {
        RepositoryKind::Local => {}
        RepositoryKind::Github => return Err(RepositoryValidationError::KindUnsupported),
    }
    if input.github_slug.is_some() {
        return Err(RepositoryValidationError::GitHubSlugUnexpected);
    }
    if input.github_remote_url.is_some() {
        return Err(RepositoryValidationError::GitHubRemoteUrlUnexpected);
    }
    let local_path = match input.local_path.as_deref() {
        Some(path) if !path.trim().is_empty() => {
            if !Path::new(path).is_absolute() {
                return Err(RepositoryValidationError::LocalPathNotAbsolute);
            }
            path.to_string()
        }
        _ => return Err(RepositoryValidationError::LocalPathRequired),
    };
    if input.name.trim().is_empty() {
        return Err(RepositoryValidationError::NameEmpty);
    }
    let integration_branch = match input.integration_branch.as_deref() {
        None => "working".to_string(),
        Some(branch) => {
            if !validate_branch_name(branch) {
                return Err(RepositoryValidationError::IntegrationBranchInvalid);
            }
            branch.to_string()
        }
    };
    let release_branch = match input.release_branch.as_deref() {
        None => None,
        Some(branch) => {
            if !validate_branch_name(branch) {
                return Err(RepositoryValidationError::ReleaseBranchInvalid);
            }
            if branch == integration_branch.as_str() {
                return Err(RepositoryValidationError::BranchesMustDiffer);
            }
            Some(branch.to_string())
        }
    };
    let checks = input.checks.clone().unwrap_or_default();
    validate_checks(&checks)?;
    let github_required_checks = input.github_required_checks.clone().unwrap_or_default();
    validate_required_checks(&github_required_checks)?;
    let risky_paths = input.risky_paths.clone().unwrap_or_default();
    validate_risky_paths(&risky_paths)?;
    Ok(ValidatedNewRepository {
        id,
        project_id: input.project_id.clone(),
        name: input.name.clone(),
        kind: RepositoryKind::Local,
        github_slug: None,
        github_remote_url: None,
        local_path: Some(local_path),
        integration_branch,
        release_branch,
        checks,
        github_required_checks,
        risky_paths,
    })
}

/// Validate an `update_repository` full-replacement payload.
///
/// Personal Projects are locked with field `repository`; GitHub-kind rows
/// stay refused while disabled; name, integration branch, release branch, and
/// full policy lists run the same validation as create. Branch existence is a
/// Hub responsibility.
pub fn validate_update_repository(
    project_kind: ProjectKind,
    current: &Repository,
    input: &UpdateRepository,
) -> Result<ValidatedRepositoryUpdate, RepositoryValidationError> {
    if project_kind == ProjectKind::Personal {
        return Err(RepositoryValidationError::PersonalProjectLocked {
            field: "repository",
        });
    }
    if current.kind == RepositoryKind::Github {
        return Err(RepositoryValidationError::KindUnsupported);
    }
    if input.name.trim().is_empty() {
        return Err(RepositoryValidationError::NameEmpty);
    }
    if !validate_branch_name(&input.integration_branch) {
        return Err(RepositoryValidationError::IntegrationBranchInvalid);
    }
    let release_branch = match input.release_branch.as_deref() {
        None => None,
        Some(branch) => {
            if !validate_branch_name(branch) {
                return Err(RepositoryValidationError::ReleaseBranchInvalid);
            }
            if branch == input.integration_branch.as_str() {
                return Err(RepositoryValidationError::BranchesMustDiffer);
            }
            Some(branch.to_string())
        }
    };
    validate_checks(&input.checks)?;
    validate_required_checks(&input.github_required_checks)?;
    validate_risky_paths(&input.risky_paths)?;
    Ok(ValidatedRepositoryUpdate {
        repo_id: input.repo_id.clone(),
        name: input.name.clone(),
        integration_branch: input.integration_branch.clone(),
        release_branch,
        checks: input.checks.clone(),
        github_required_checks: input.github_required_checks.clone(),
        risky_paths: input.risky_paths.clone(),
    })
}

/// Validate a `remove_repository` command against the Project kind.
///
/// Personal Projects refuse explicit Repository removal with field
/// `repository`. Default-repository and Task-reference checks belong to the
/// store.
pub fn validate_remove_repository(
    project_kind: ProjectKind,
    _repo_id: impl AsRef<str>,
) -> Result<(), RepositoryValidationError> {
    if project_kind == ProjectKind::Personal {
        return Err(RepositoryValidationError::PersonalProjectLocked {
            field: "repository",
        });
    }
    Ok(())
}

/// Validate a `set_project_default_repo` command against the Project kind.
///
/// Personal Projects refuse default changes and clearing with field
/// `defaultRepoId`. Repository membership in the Project belongs to the
/// store.
pub fn validate_set_project_default_repo(
    project_kind: ProjectKind,
    _repo_id: Option<EntityId>,
) -> Result<(), RepositoryValidationError> {
    if project_kind == ProjectKind::Personal {
        return Err(RepositoryValidationError::PersonalProjectLocked {
            field: "defaultRepoId",
        });
    }
    Ok(())
}
