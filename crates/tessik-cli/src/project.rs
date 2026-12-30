//! `tessik-cli project ...` flows: Project reads and setup commands.
//!
//! Reads use the unauthenticated `/api/meta` protocol gate followed by
//! authenticated contract GET routes. Writes post one `tessik-contract`
//! `CommandRequest` to `/api/commands`. Output prints only non-secret Project
//! facts; tokens, Curved credentials, and envelope messages never appear.

use tessik_contract::{
    ClearProjectCurvedBinding, Command, CommandResult, CreateProject, Project, ProjectsResponse,
    SetProjectCurvedBinding, SetProjectDefaultRepo, UpdateProject,
};

use crate::error::CliError;
use crate::protocol::{HubSession, send_command};

pub(crate) fn run_list() -> Result<String, CliError> {
    let session = HubSession::connect()?;
    let response: ProjectsResponse = session.get_json("/api/projects")?;

    let mut output = String::new();
    for (index, project) in response.projects.iter().enumerate() {
        if index > 0 {
            output.push('\n');
        }
        output.push_str(&format_project(project));
    }
    Ok(output)
}

pub(crate) fn run_create(
    key: &str,
    name: &str,
    autonomy: Option<&str>,
) -> Result<String, CliError> {
    // Key grammar, the PERSONAL reservation, name non-emptiness, and autonomy
    // spelling are validated by the Hub with typed refusals; the CLI forwards
    // raw values so one validator owns the rules.
    let command = Command::CreateProject(CreateProject {
        key: key.to_string(),
        name: name.to_string(),
        autonomy: autonomy.map(str::to_string),
    });
    send_command(command, |result| match result {
        CommandResult::ProjectCreated(project) => Some(format_project(&project)),
        _ => None,
    })
}

/// Print one Project as its deterministic non-secret fact block.
///
/// Absent optional values render as the literal `null`; timestamps are part
/// of the wire row but stay out of CLI output.
fn format_project(project: &Project) -> String {
    format!(
        "key: {}\nname: {}\nkind: {}\nautonomy: {}\nid: {}\ndefaultRepoId: {}\ncurvedBaseUrl: {}\ncurvedProjectKey: {}\n",
        project.key,
        project.name,
        project.kind.as_str(),
        project.autonomy.as_str(),
        project.id,
        project.default_repo_id.as_deref().unwrap_or("null"),
        project.curved_base_url.as_deref().unwrap_or("null"),
        project.curved_project_key.as_deref().unwrap_or("null"),
    )
}

pub(crate) fn run_show(project_id: &str) -> Result<String, CliError> {
    let project_id = validate_uuid(project_id)?;
    let session = HubSession::connect()?;
    let project: Project = session.get_json(&format!("/api/projects/{project_id}"))?;
    Ok(format_project(&project))
}

/// Validate a Project identifier argument as a UUID and return its canonical
/// lowercase form. Malformed ids are usage errors before any Hub request,
/// which also keeps arbitrary text out of request paths and payloads.
fn validate_uuid(project_id: &str) -> Result<String, CliError> {
    uuid::Uuid::parse_str(project_id)
        .map(|id| id.to_string())
        .map_err(|_| CliError::InvalidUsage)
}

pub(crate) fn run_update(
    project_id: &str,
    name: &str,
    autonomy: Option<&str>,
) -> Result<String, CliError> {
    let project_id = validate_uuid(project_id)?;
    // Key and kind are immutable and never sent; the Hub validates bounds
    // and the personal lock with typed refusals.
    let command = Command::UpdateProject(UpdateProject {
        project_id,
        name: Some(name.to_string()),
        autonomy: autonomy.map(str::to_string),
    });
    send_command(command, |result| match result {
        CommandResult::ProjectUpdated(project) => Some(format_project(&project)),
        _ => None,
    })
}

pub(crate) fn run_set_curved_binding(
    project_id: &str,
    curved_base_url: &str,
    curved_project_key: &str,
) -> Result<String, CliError> {
    let project_id = validate_uuid(project_id)?;
    // The base URL is forwarded raw; the Hub normalizes it to an HTTPS
    // origin and refuses non-conforming values with typed details.
    let command = Command::SetProjectCurvedBinding(SetProjectCurvedBinding {
        project_id,
        curved_base_url: curved_base_url.to_string(),
        curved_project_key: curved_project_key.to_string(),
    });
    send_command(command, |result| match result {
        CommandResult::ProjectCurvedBindingChanged(project) => Some(format_project(&project)),
        _ => None,
    })
}

pub(crate) fn run_clear_curved_binding(project_id: &str) -> Result<String, CliError> {
    let project_id = validate_uuid(project_id)?;
    // Clearing an unbound standard Project stays an idempotent success owned
    // by the Hub validator.
    let command = Command::ClearProjectCurvedBinding(ClearProjectCurvedBinding { project_id });
    send_command(command, |result| match result {
        CommandResult::ProjectCurvedBindingChanged(project) => Some(format_project(&project)),
        _ => None,
    })
}

pub(crate) fn run_set_default_repo(
    project_id: &str,
    repo_id: Option<&str>,
) -> Result<String, CliError> {
    let project_id = validate_uuid(project_id)?;
    let repo_id = match repo_id {
        Some(repo_id) => Some(validate_uuid(repo_id)?),
        None => None,
    };
    let command = Command::SetProjectDefaultRepo(SetProjectDefaultRepo {
        project_id,
        repo_id,
    });
    send_command(command, |result| match result {
        CommandResult::ProjectDefaultRepoChanged(project) => Some(format_project(&project)),
        _ => None,
    })
}
