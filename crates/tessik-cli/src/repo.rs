//! `tessik-cli repo ...` flows: Repository reads and lifecycle commands.
//!
//! Reads use the unauthenticated `/api/meta` protocol gate followed by
//! authenticated contract GET routes. Writes post one `tessik-contract`
//! `CommandRequest` to `/api/commands`. Output prints only non-secret
//! Repository facts; tokens, raw options argv, and envelope messages never
//! appear.

use serde_json::Value;
use tessik_contract::{
    Command, CommandResult, CreateRepository, RemoveRepository, RepoCheck, RepositoriesResponse,
    Repository, RepositoryDetail, RepositoryKind, UpdateRepository,
};

use crate::error::CliError;
use crate::protocol::{HubSession, send_command};

const ADD_OPTION_KEYS: [&str; 5] = [
    "integrationBranch",
    "releaseBranch",
    "checks",
    "githubRequiredChecks",
    "riskyPaths",
];

const UPDATE_OPTION_KEYS: [&str; 6] = [
    "name",
    "integrationBranch",
    "releaseBranch",
    "checks",
    "githubRequiredChecks",
    "riskyPaths",
];

pub(crate) fn run_list() -> Result<String, CliError> {
    let session = HubSession::connect()?;
    let response: RepositoriesResponse = session.get_json("/api/repositories")?;

    let mut output = String::new();
    for (index, repository) in response.repositories.iter().enumerate() {
        if index > 0 {
            output.push('\n');
        }
        output.push_str(&format_repository(repository)?);
    }
    Ok(output)
}

pub(crate) fn run_show(repo_id: &str) -> Result<String, CliError> {
    let repo_id = validate_uuid(repo_id)?;
    let session = HubSession::connect()?;
    let repository: RepositoryDetail = session.get_json(&format!("/api/repositories/{repo_id}"))?;
    format_repository_detail(&repository)
}

pub(crate) fn run_add(
    project_id: &str,
    name: &str,
    local_path: &str,
    options_json: Option<&str>,
) -> Result<String, CliError> {
    let project_id = validate_uuid(project_id)?;
    let options = parse_add_options(options_json)?;
    let command = Command::CreateRepository(CreateRepository {
        project_id,
        name: name.to_string(),
        kind: RepositoryKind::Local,
        github_slug: None,
        github_remote_url: None,
        local_path: Some(local_path.to_string()),
        integration_branch: options.integration_branch,
        release_branch: options.release_branch,
        checks: options.checks,
        github_required_checks: options.github_required_checks,
        risky_paths: options.risky_paths,
    });
    send_command(command, |result| match result {
        CommandResult::RepositoryCreated(repository) => Some(format_repository(&repository)),
        _ => None,
    })?
}

pub(crate) fn run_update(repo_id: &str, options_json: &str) -> Result<String, CliError> {
    let repo_id = validate_uuid(repo_id)?;
    let options = parse_update_options(options_json)?;
    let command = Command::UpdateRepository(UpdateRepository {
        repo_id,
        name: options.name,
        integration_branch: options.integration_branch,
        release_branch: options.release_branch,
        checks: options.checks,
        github_required_checks: options.github_required_checks,
        risky_paths: options.risky_paths,
    });
    send_command(command, |result| match result {
        CommandResult::RepositoryUpdated(repository) => Some(format_repository(&repository)),
        _ => None,
    })?
}

pub(crate) fn run_remove(repo_id: &str) -> Result<String, CliError> {
    let repo_id = validate_uuid(repo_id)?;
    let command = Command::RemoveRepository(RemoveRepository { repo_id });
    send_command(command, |result| match result {
        CommandResult::RepositoryRemoved(repository) => Some(format_repository(&repository)),
        _ => None,
    })?
}

struct UpdateOptions {
    name: String,
    integration_branch: String,
    release_branch: Option<String>,
    checks: Vec<RepoCheck>,
    github_required_checks: Vec<String>,
    risky_paths: Vec<String>,
}

fn parse_update_options(options_json: &str) -> Result<UpdateOptions, CliError> {
    let value: Value = serde_json::from_str(options_json).map_err(|_| CliError::InvalidUsage)?;
    let object = value.as_object().ok_or(CliError::InvalidUsage)?;
    for key in object.keys() {
        if !UPDATE_OPTION_KEYS.contains(&key.as_str()) {
            return Err(CliError::InvalidUsage);
        }
    }
    for key in UPDATE_OPTION_KEYS {
        if !object.contains_key(key) {
            return Err(CliError::InvalidUsage);
        }
    }

    Ok(UpdateOptions {
        name: parse_string(object.get("name").ok_or(CliError::InvalidUsage)?)?,
        integration_branch: parse_string(
            object
                .get("integrationBranch")
                .ok_or(CliError::InvalidUsage)?,
        )?,
        release_branch: parse_optional_string(
            object.get("releaseBranch").ok_or(CliError::InvalidUsage)?,
        )?,
        checks: parse_checks(object.get("checks").ok_or(CliError::InvalidUsage)?)?,
        github_required_checks: parse_string_array(
            object
                .get("githubRequiredChecks")
                .ok_or(CliError::InvalidUsage)?,
        )?,
        risky_paths: parse_string_array(object.get("riskyPaths").ok_or(CliError::InvalidUsage)?)?,
    })
}

fn parse_string(value: &Value) -> Result<String, CliError> {
    value
        .as_str()
        .map(str::to_string)
        .ok_or(CliError::InvalidUsage)
}

#[derive(Default)]
struct AddOptions {
    integration_branch: Option<String>,
    release_branch: Option<String>,
    checks: Option<Vec<RepoCheck>>,
    github_required_checks: Option<Vec<String>>,
    risky_paths: Option<Vec<String>>,
}

fn parse_add_options(options_json: Option<&str>) -> Result<AddOptions, CliError> {
    let Some(text) = options_json else {
        return Ok(AddOptions::default());
    };
    let value: Value = serde_json::from_str(text).map_err(|_| CliError::InvalidUsage)?;
    let object = value.as_object().ok_or(CliError::InvalidUsage)?;
    for key in object.keys() {
        if !ADD_OPTION_KEYS.contains(&key.as_str()) {
            return Err(CliError::InvalidUsage);
        }
    }

    let mut options = AddOptions::default();
    if let Some(value) = object.get("integrationBranch") {
        options.integration_branch = parse_optional_string(value)?;
    }
    if let Some(value) = object.get("releaseBranch") {
        options.release_branch = parse_optional_string(value)?;
    }
    if let Some(value) = object.get("checks") {
        options.checks = parse_optional_checks(value)?;
    }
    if let Some(value) = object.get("githubRequiredChecks") {
        options.github_required_checks = parse_optional_string_array(value)?;
    }
    if let Some(value) = object.get("riskyPaths") {
        options.risky_paths = parse_optional_string_array(value)?;
    }
    Ok(options)
}

fn parse_optional_string(value: &Value) -> Result<Option<String>, CliError> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_str()
        .map(|text| Some(text.to_string()))
        .ok_or(CliError::InvalidUsage)
}

fn parse_optional_checks(value: &Value) -> Result<Option<Vec<RepoCheck>>, CliError> {
    if value.is_null() {
        return Ok(None);
    }
    parse_checks(value).map(Some)
}

fn parse_optional_string_array(value: &Value) -> Result<Option<Vec<String>>, CliError> {
    if value.is_null() {
        return Ok(None);
    }
    parse_string_array(value).map(Some)
}

fn parse_checks(value: &Value) -> Result<Vec<RepoCheck>, CliError> {
    let items = value.as_array().ok_or(CliError::InvalidUsage)?;
    let mut checks = Vec::with_capacity(items.len());
    for item in items {
        let object = item.as_object().ok_or(CliError::InvalidUsage)?;
        if object.len() != 2 || !object.contains_key("name") || !object.contains_key("command") {
            return Err(CliError::InvalidUsage);
        }
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .ok_or(CliError::InvalidUsage)?;
        let command = object
            .get("command")
            .and_then(Value::as_str)
            .ok_or(CliError::InvalidUsage)?;
        checks.push(RepoCheck {
            name: name.to_string(),
            command: command.to_string(),
        });
    }
    Ok(checks)
}

fn parse_string_array(value: &Value) -> Result<Vec<String>, CliError> {
    let items = value.as_array().ok_or(CliError::InvalidUsage)?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or(CliError::InvalidUsage)
        })
        .collect()
}

/// Validate a Project or Repository identifier argument as a UUID and return
/// its canonical lowercase form. Malformed ids are usage errors before any
/// Hub request, which also keeps arbitrary text out of request paths and
/// payloads.
fn validate_uuid(value: &str) -> Result<String, CliError> {
    uuid::Uuid::parse_str(value)
        .map(|id| id.to_string())
        .map_err(|_| CliError::InvalidUsage)
}

struct RepositoryFacts<'a> {
    id: &'a str,
    project_id: &'a str,
    name: &'a str,
    kind: RepositoryKind,
    github_slug: Option<&'a str>,
    github_remote_url: Option<&'a str>,
    local_path: Option<&'a str>,
    integration_branch: &'a str,
    release_branch: Option<&'a str>,
    checks: &'a [RepoCheck],
    github_required_checks: &'a [String],
    risky_paths: &'a [String],
}

fn format_repository(repository: &Repository) -> Result<String, CliError> {
    format_repository_facts(&RepositoryFacts {
        id: &repository.id,
        project_id: &repository.project_id,
        name: &repository.name,
        kind: repository.kind,
        github_slug: repository.github_slug.as_deref(),
        github_remote_url: repository.github_remote_url.as_deref(),
        local_path: repository.local_path.as_deref(),
        integration_branch: &repository.integration_branch,
        release_branch: repository.release_branch.as_deref(),
        checks: &repository.checks,
        github_required_checks: &repository.github_required_checks,
        risky_paths: &repository.risky_paths,
    })
}

fn format_repository_detail(repository: &RepositoryDetail) -> Result<String, CliError> {
    format_repository_facts(&RepositoryFacts {
        id: &repository.id,
        project_id: &repository.project_id,
        name: &repository.name,
        kind: repository.kind,
        github_slug: repository.github_slug.as_deref(),
        github_remote_url: repository.github_remote_url.as_deref(),
        local_path: repository.local_path.as_deref(),
        integration_branch: &repository.integration_branch,
        release_branch: repository.release_branch.as_deref(),
        checks: &repository.checks,
        github_required_checks: &repository.github_required_checks,
        risky_paths: &repository.risky_paths,
    })
}

/// Print one Repository as its deterministic non-secret fact block.
///
/// The `localPath` line appears only when present (local kind). Every other
/// absent optional renders as the literal `null`, and arrays render as
/// compact canonical JSON. Timestamps stay on the wire row and out of CLI
/// output.
fn format_repository_facts(facts: &RepositoryFacts<'_>) -> Result<String, CliError> {
    let checks = serde_json::to_string(facts.checks).map_err(|_| CliError::InvalidResponse)?;
    let github_required_checks = serde_json::to_string(facts.github_required_checks)
        .map_err(|_| CliError::InvalidResponse)?;
    let risky_paths =
        serde_json::to_string(facts.risky_paths).map_err(|_| CliError::InvalidResponse)?;

    let mut output = format!(
        "id: {}\nprojectId: {}\nname: {}\nkind: {}\ngithubSlug: {}\ngithubRemoteUrl: {}\n",
        facts.id,
        facts.project_id,
        facts.name,
        facts.kind.as_str(),
        facts.github_slug.unwrap_or("null"),
        facts.github_remote_url.unwrap_or("null"),
    );
    if let Some(local_path) = facts.local_path {
        output.push_str(&format!("localPath: {local_path}\n"));
    }
    output.push_str(&format!(
        "integrationBranch: {}\nreleaseBranch: {}\nchecks: {checks}\ngithubRequiredChecks: {github_required_checks}\nriskyPaths: {risky_paths}\n",
        facts.integration_branch,
        facts.release_branch.unwrap_or("null"),
    ));
    Ok(output)
}
