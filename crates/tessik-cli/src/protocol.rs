//! Shared Hub protocol handshake and authenticated request helpers.
//!
//! Every command follows the same sequence: discover the Hub endpoint, probe
//! the unauthenticated `/api/meta` route, gate on the protocol major before
//! attaching the bearer token, then decode the authenticated response.

use serde::de::DeserializeOwned;
use tessik_contract::{
    Command, CommandRequest, CommandResponse, CommandResult, MetaResponse, Snapshot,
    protocol_major_matches,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::discovery::{self, HubConfig};
use crate::error::{self, CliError};
use crate::http;

/// A discovered Hub endpoint whose protocol major has already been checked.
///
/// Construction performs discovery and the unauthenticated `/api/meta` gate,
/// so authenticated request methods can never send the bearer token to an
/// incompatible Hub.
pub(crate) struct HubSession {
    config: HubConfig,
}

impl HubSession {
    pub(crate) fn connect() -> Result<Self, CliError> {
        let home = discovery::resolve_home()?;
        let config = discovery::read_hub_config(&home)?;

        let meta_response = http::get(config.port(), "/api/meta", None)?;
        let meta: MetaResponse = decode_success(&meta_response)?;
        // Pre-auth version gate: never send the bearer token to a Hub with a
        // different protocol major.
        if !protocol_major_matches(&meta.protocol_version) {
            return Err(CliError::ProtocolIncompatible);
        }

        Ok(Self { config })
    }

    pub(crate) fn snapshot(&self) -> Result<Snapshot, CliError> {
        let response = http::get(
            self.config.port(),
            "/api/snapshot",
            Some(self.config.token()),
        )?;
        let snapshot: Snapshot = decode_success(&response)?;
        if !protocol_major_matches(&snapshot.protocol_version) {
            return Err(CliError::ProtocolIncompatible);
        }
        Ok(snapshot)
    }

    pub(crate) fn post_command(&self, body: &[u8]) -> Result<CommandResponse, CliError> {
        let response = http::post_json(
            self.config.port(),
            "/api/commands",
            Some(self.config.token()),
            body,
        )?;
        decode_success(&response)
    }

    /// Send an authenticated `GET` to a contract read route and decode the
    /// JSON response. The caller must hold a gated session from `connect`.
    pub(crate) fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, CliError> {
        let response = http::get(self.config.port(), path, Some(self.config.token()))?;
        decode_success(&response)
    }
}

/// Post one `CommandRequest` with a fresh UUIDv7 command id and map the
/// expected result variant out of the response.
///
/// The `/api/meta` protocol gate always runs before the request is posted.
/// A mismatched response command id or missing expected variant is reported
/// as [`CliError::InvalidResponse`].
pub(crate) fn send_command<T>(
    command: Command,
    extract: impl FnOnce(CommandResult) -> Option<T>,
) -> Result<T, CliError> {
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
    extract(decoded.result).ok_or(CliError::InvalidResponse)
}

pub(crate) fn decode_success<T: DeserializeOwned>(
    response: &http::Response,
) -> Result<T, CliError> {
    if !(200..300).contains(&response.status) {
        return Err(error::classify_error(response));
    }
    serde_json::from_slice(&response.body).map_err(|_| CliError::InvalidResponse)
}
