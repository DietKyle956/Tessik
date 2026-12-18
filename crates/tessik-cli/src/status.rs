//! `tessik-cli status` flow: discovery, meta probe, snapshot read, output.

use serde::de::DeserializeOwned;
use tessik_contract::{ErrorCode, ErrorEnvelope, MetaResponse, Snapshot, protocol_major_matches};

use crate::discovery;
use crate::error::CliError;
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

fn decode_success<T: DeserializeOwned>(response: &http::Response) -> Result<T, CliError> {
    if !(200..300).contains(&response.status) {
        return Err(classify_error(response));
    }
    serde_json::from_slice(&response.body).map_err(|_| CliError::InvalidResponse)
}

fn classify_error(response: &http::Response) -> CliError {
    // Only the typed error code is used for classification; envelope messages
    // and bodies are never echoed to the CLI surfaces.
    let code = serde_json::from_slice::<ErrorEnvelope>(&response.body)
        .ok()
        .map(|envelope| envelope.error.code);
    match (response.status, code) {
        (401, _) | (_, Some(ErrorCode::Unauthorized)) => CliError::AuthFailed,
        (403, _) | (_, Some(ErrorCode::Forbidden)) => CliError::HubForbidden,
        (426, _) | (_, Some(ErrorCode::ProtocolIncompatible)) => CliError::ProtocolIncompatible,
        _ => CliError::HubError,
    }
}
