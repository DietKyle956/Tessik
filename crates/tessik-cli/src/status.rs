//! `tessik-cli status` flow: discovery, meta probe, snapshot read, output.

use serde::de::DeserializeOwned;
use tessik_contract::{MetaResponse, Snapshot, protocol_major_matches};

use crate::discovery;
use crate::error::{self, CliError};
use crate::http;

pub(crate) fn run_status() -> Result<String, CliError> {
    let home = discovery::resolve_home()?;
    let config = discovery::read_hub_config(&home)?;

    let meta_response = http::get(config.port(), "/api/meta", None)?;
    let meta: MetaResponse = decode_success(&meta_response)?;
    // Pre-auth version gate: never send the bearer token to a Hub with a
    // different protocol major.
    if !protocol_major_matches(&meta.protocol_version) {
        return Err(CliError::ProtocolIncompatible);
    }

    let snapshot_response = http::get(config.port(), "/api/snapshot", Some(config.token()))?;
    let snapshot: Snapshot = decode_success(&snapshot_response)?;
    if !protocol_major_matches(&snapshot.protocol_version) {
        return Err(CliError::ProtocolIncompatible);
    }
    // The snapshot's hubName, protocolVersion, recordId, and seq are the
    // authoritative output values; meta is used only for the pre-auth check
    // so a live name change between requests does not fail the status read.

    Ok(format!(
        "reachable: true\nhubName: {}\nprotocolVersion: {}\nrecordId: {}\ncursor: {}\n",
        snapshot.hub_name, snapshot.protocol_version, snapshot.record_id, snapshot.seq
    ))
}

pub(crate) fn decode_success<T: DeserializeOwned>(
    response: &http::Response,
) -> Result<T, CliError> {
    if !(200..300).contains(&response.status) {
        return Err(error::classify_error(response));
    }
    serde_json::from_slice(&response.body).map_err(|_| CliError::InvalidResponse)
}
