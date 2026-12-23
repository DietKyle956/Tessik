//! Command-line client for Tessik Hub.
//!
//! `tessik-cli` is a same-user non-browser client that reads `hub.json`,
//! authenticates with the bootstrap bearer token over loopback, and speaks
//! only the `tessik-contract` wire protocol (ADR 0001, 0003, 0009).

mod discovery;
mod error;
mod http;
mod protocol;
mod roles;
mod status;

use std::ffi::OsString;

pub use error::CliError;

/// Run the CLI with arguments after the program name and return stdout text.
pub fn run(args: &[OsString]) -> Result<String, CliError> {
    let mut text = Vec::with_capacity(args.len());
    for arg in args {
        match arg.to_str() {
            Some(value) => text.push(value),
            None => return Err(CliError::InvalidUsage),
        }
    }

    match text.as_slice() {
        ["status"] => status::run_status(),
        ["settings", "roles", "get"] => roles::run_get(),
        ["settings", "roles", "set", role, provider] => roles::run_set(role, provider, None, None),
        ["settings", "roles", "set", role, provider, model_id] => {
            roles::run_set(role, provider, Some(model_id), None)
        }
        [
            "settings",
            "roles",
            "set",
            role,
            provider,
            model_id,
            thinking_level,
        ] => roles::run_set(role, provider, Some(model_id), Some(thinking_level)),
        ["settings", "roles", "clear", role] => roles::run_clear(role),
        _ => Err(CliError::InvalidUsage),
    }
}
