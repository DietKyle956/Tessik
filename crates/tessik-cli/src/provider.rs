//! `tessik-cli provider ...` flows: sanitized status reads and write-only key
//! commands.
//!
//! `provider status` uses the unauthenticated `/api/meta` protocol gate
//! followed by the authenticated `/api/snapshot` read. `provider key
//! save|remove|verify` use the same gate and post one `tessik-contract`
//! `CommandRequest` to `/api/commands`. A key is read only from stdin and is
//! never accepted on argv or echoed to stdout, stderr, or errors.

use std::io::{BufRead, stdin};

use tessik_contract::{
    Command, CommandRequest, CommandResponse, CommandResult, Provider, ProviderStatus,
    RemoveProviderKey, SaveProviderKey, VerifyProviderKey,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::CliError;
use crate::protocol::HubSession;

pub(crate) fn run_status() -> Result<String, CliError> {
    let snapshot = HubSession::connect()?.snapshot()?;
    let mut output = String::new();
    for status in &snapshot.settings.provider_status {
        output.push_str(&format_status(status));
    }
    Ok(output)
}

pub(crate) fn run_save(provider: &str) -> Result<String, CliError> {
    let provider = parse_provider(provider)?;
    // Read the key before touching the Hub so an empty input fails without a
    // request. The key value never enters an error or output string.
    let mut key = read_key_from_stdin()?;
    let key = std::mem::take(&mut *key);
    let command = Command::SaveProviderKey(SaveProviderKey { provider, key });
    let response = send_command(command)?;
    match response.result {
        CommandResult::ProviderKeySaved(status) => Ok(format_status(&status)),
        _ => Err(CliError::InvalidResponse),
    }
}

pub(crate) fn run_remove(provider: &str) -> Result<String, CliError> {
    let provider = parse_provider(provider)?;
    let command = Command::RemoveProviderKey(RemoveProviderKey { provider });
    let response = send_command(command)?;
    match response.result {
        CommandResult::ProviderKeyRemoved(status) => Ok(format_status(&status)),
        _ => Err(CliError::InvalidResponse),
    }
}

pub(crate) fn run_verify(provider: &str) -> Result<String, CliError> {
    let provider = parse_provider(provider)?;
    let command = Command::VerifyProviderKey(VerifyProviderKey { provider });
    let response = send_command(command)?;
    match response.result {
        CommandResult::ProviderKeyVerified(status) => Ok(format_status(&status)),
        _ => Err(CliError::InvalidResponse),
    }
}

fn parse_provider(label: &str) -> Result<Provider, CliError> {
    match Provider::parse(label) {
        Some(Provider::Deepseek) => Ok(Provider::Deepseek),
        Some(Provider::Zai) => Ok(Provider::Zai),
        // `local_jev` has no provider key account or command in V1.
        _ => Err(CliError::InvalidUsage),
    }
}

fn read_key_from_stdin() -> Result<Zeroizing<String>, CliError> {
    let mut line = Zeroizing::new(String::new());
    let stdin = stdin();
    let mut handle = stdin.lock();
    handle
        .read_line(&mut line)
        .map_err(|_| CliError::InvalidProviderKey)?;
    // Strip trailing CR/LF only; surrounding spaces are part of the key.
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    if line.trim().is_empty() {
        return Err(CliError::InvalidProviderKey);
    }
    Ok(line)
}

fn send_command(command: Command) -> Result<CommandResponse, CliError> {
    let session = HubSession::connect()?;

    let command_id = Uuid::now_v7().to_string();
    let request = CommandRequest {
        command_id: command_id.clone(),
        command,
    };
    let body = Zeroizing::new(serde_json::to_vec(&request).map_err(|_| CliError::InvalidResponse)?);

    let decoded = session.post_command(&body)?;
    if decoded.command_id != command_id {
        return Err(CliError::InvalidResponse);
    }
    Ok(decoded)
}

fn format_status(status: &ProviderStatus) -> String {
    format!(
        "{}: configured={} verification={}\n",
        status.provider.as_str(),
        if status.configured { "yes" } else { "no" },
        status.verification.as_str(),
    )
}
