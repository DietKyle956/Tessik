//! `tessik-cli settings roles get|set|clear` flows.
//!
//! Reads use the unauthenticated `/api/meta` protocol gate followed by the
//! authenticated `/api/snapshot` read. Writes use the same protocol gate and
//! then post one `tessik-contract` `CommandRequest` to `/api/commands`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use tessik_contract::{
    ClearRoleOverride, Command, CommandRequest, CommandResponse, CommandResult, MetaResponse,
    RoleAssignment, SetRoleOverride, Snapshot, protocol_major_matches,
};

use crate::discovery;
use crate::error::CliError;
use crate::http;
use crate::status::decode_success;

static COMMAND_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn run_get() -> Result<String, CliError> {
    let home = discovery::resolve_home()?;
    let config = discovery::read_hub_config(&home)?;

    check_meta_protocol(config.port())?;

    let snapshot_response = http::get(config.port(), "/api/snapshot", Some(config.token()))?;
    let snapshot: Snapshot = decode_success(&snapshot_response)?;
    if !protocol_major_matches(&snapshot.protocol_version) {
        return Err(CliError::ProtocolIncompatible);
    }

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
    let response = send_command(command)?;
    match response.result {
        CommandResult::RoleOverrideSet(result) => Ok(format!(
            "{}: {}\n",
            result.role.as_str(),
            format_assignment(&result.assignment)
        )),
        _ => Err(CliError::InvalidResponse),
    }
}

pub(crate) fn run_clear(role: &str) -> Result<String, CliError> {
    let command = Command::ClearRoleOverride(ClearRoleOverride {
        role: role.to_string(),
    });
    let response = send_command(command)?;
    match response.result {
        CommandResult::RoleOverrideCleared(result) => {
            Ok(format!("{}: cleared\n", result.role.as_str()))
        }
        _ => Err(CliError::InvalidResponse),
    }
}

fn check_meta_protocol(port: u16) -> Result<(), CliError> {
    let meta_response = http::get(port, "/api/meta", None)?;
    let meta: MetaResponse = decode_success(&meta_response)?;
    if !protocol_major_matches(&meta.protocol_version) {
        return Err(CliError::ProtocolIncompatible);
    }
    Ok(())
}

fn send_command(command: Command) -> Result<CommandResponse, CliError> {
    let home = discovery::resolve_home()?;
    let config = discovery::read_hub_config(&home)?;

    // Pre-auth version gate: never send the bearer token to a Hub with a
    // different protocol major.
    check_meta_protocol(config.port())?;

    let command_id = generate_command_id();
    let request = CommandRequest {
        command_id: command_id.clone(),
        command,
    };
    let body = serde_json::to_vec(&request).map_err(|_| CliError::InvalidResponse)?;

    let response = http::post_json(config.port(), "/api/commands", Some(config.token()), &body)?;
    let decoded: CommandResponse = decode_success(&response)?;
    if decoded.command_id != command_id {
        return Err(CliError::InvalidResponse);
    }
    Ok(decoded)
}

fn generate_command_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let counter = COMMAND_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("cli-{millis}-{}-{counter}", std::process::id())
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
