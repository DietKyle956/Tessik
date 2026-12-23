//! Shared Hub protocol handshake and authenticated request helpers.
//!
//! Every command follows the same sequence: discover the Hub endpoint, probe
//! the unauthenticated `/api/meta` route, gate on the protocol major before
//! attaching the bearer token, then decode the authenticated response.

use serde::de::DeserializeOwned;
use tessik_contract::{CommandResponse, MetaResponse, Snapshot, protocol_major_matches};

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
}

pub(crate) fn decode_success<T: DeserializeOwned>(
    response: &http::Response,
) -> Result<T, CliError> {
    if !(200..300).contains(&response.status) {
        return Err(error::classify_error(response));
    }
    serde_json::from_slice(&response.body).map_err(|_| CliError::InvalidResponse)
}
