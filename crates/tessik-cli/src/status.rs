//! `tessik-cli status` flow: discovery, meta probe, snapshot read, output.

use crate::error::CliError;
use crate::protocol::HubSession;

pub(crate) fn run_status() -> Result<String, CliError> {
    let snapshot = HubSession::connect()?.snapshot()?;
    // The snapshot's hubName, protocolVersion, recordId, and seq are the
    // authoritative output values; meta is used only for the pre-auth check
    // so a live name change between requests does not fail the status read.

    Ok(format!(
        "reachable: true\nhubName: {}\nprotocolVersion: {}\nrecordId: {}\ncursor: {}\n",
        snapshot.hub_name, snapshot.protocol_version, snapshot.record_id, snapshot.seq
    ))
}
