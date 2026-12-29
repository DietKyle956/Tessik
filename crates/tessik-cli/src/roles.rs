//! `tessik-cli settings roles get|set|clear` flows.
//!
//! Reads use the unauthenticated `/api/meta` protocol gate followed by the
//! authenticated `/api/snapshot` read. Writes use the same protocol gate and
//! then post one `tessik-contract` `CommandRequest` to `/api/commands`.

use tessik_contract::{ClearRoleOverride, Command, CommandResult, RoleAssignment, SetRoleOverride};

use crate::error::CliError;
use crate::protocol::{HubSession, send_command};

pub(crate) fn run_get() -> Result<String, CliError> {
    let snapshot = HubSession::connect()?.snapshot()?;

    let roles = snapshot
        .settings
        .model_roles
        .as_ref()
        .ok_or(CliError::InvalidResponse)?;
    let overrides = &snapshot.settings.model_role_overrides;
    Ok(format!(
        "mind: {} {}\ndrone: {} {}\nspecial_circumstances: {} {}\n",
        format_assignment(&roles.mind),
        marker(overrides.mind.is_some()),
        format_assignment(&roles.drone),
        marker(overrides.drone.is_some()),
        format_assignment(&roles.special_circumstances),
        marker(overrides.special_circumstances.is_some()),
    ))
}

pub(crate) fn run_set(
    role: &str,
    provider: &str,
    model_id: Option<&str>,
    thinking_level: Option<&str>,
) -> Result<String, CliError> {
    let command = Command::SetRoleOverride(SetRoleOverride {
        role: role.to_string(),
        provider: provider.to_string(),
        model_id: model_id.map(str::to_string),
        thinking_level: thinking_level.map(str::to_string),
    });
    send_command(command, |result| match result {
        CommandResult::RoleOverrideSet(result) => Some(format!(
            "{}: {}\n",
            result.role.as_str(),
            format_assignment(&result.assignment)
        )),
        _ => None,
    })
}

pub(crate) fn run_clear(role: &str) -> Result<String, CliError> {
    let command = Command::ClearRoleOverride(ClearRoleOverride {
        role: role.to_string(),
    });
    send_command(command, |result| match result {
        CommandResult::RoleOverrideCleared(result) => {
            Some(format!("{}: cleared\n", result.role.as_str()))
        }
        _ => None,
    })
}

fn format_assignment(assignment: &RoleAssignment) -> String {
    let mut text = format!("{}/{}", assignment.provider.as_str(), assignment.model_id);
    if let Some(level) = assignment.thinking_level {
        text.push('/');
        text.push_str(level.as_str());
    }
    text
}

fn marker(is_override: bool) -> &'static str {
    if is_override { "override" } else { "default" }
}
