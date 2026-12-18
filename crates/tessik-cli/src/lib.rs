//! Command-line client for Tessik Hub.
//!
//! `tessik-cli` is a same-user non-browser client that reads `hub.json`,
//! authenticates with the bootstrap bearer token over loopback, and speaks
//! only the `tessik-contract` wire protocol (ADR 0001, 0003, 0009).

mod discovery;
mod error;
mod http;
mod status;

use std::ffi::OsString;

pub use error::CliError;

/// Run the CLI with arguments after the program name and return stdout text.
pub fn run(args: &[OsString]) -> Result<String, CliError> {
    if args.len() != 1 || args[0] != "status" {
        return Err(CliError::InvalidUsage);
    }
    status::run_status()
}
