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
    Command, CommandResult, Provider, ProviderStatus, RemoveProviderKey, SaveProviderKey,
    VerifyProviderKey,
};
use zeroize::Zeroizing;

use crate::error::CliError;
use crate::protocol::{HubSession, send_command};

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
    send_command(command, |result| match result {
        CommandResult::ProviderKeySaved(status) => Some(format_status(&status)),
        _ => None,
    })
}

pub(crate) fn run_remove(provider: &str) -> Result<String, CliError> {
    let provider = parse_provider(provider)?;
    let command = Command::RemoveProviderKey(RemoveProviderKey { provider });
    send_command(command, |result| match result {
        CommandResult::ProviderKeyRemoved(status) => Some(format_status(&status)),
        _ => None,
    })
}

pub(crate) fn run_verify(provider: &str) -> Result<String, CliError> {
    let provider = parse_provider(provider)?;
    let command = Command::VerifyProviderKey(VerifyProviderKey { provider });
    send_command(command, |result| match result {
        CommandResult::ProviderKeyVerified(status) => Some(format_status(&status)),
        _ => None,
    })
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

fn format_status(status: &ProviderStatus) -> String {
    format!(
        "{}: configured={} verification={}\n",
        status.provider.as_str(),
        if status.configured { "yes" } else { "no" },
        status.verification.as_str(),
    )
}
