//! Shared helpers for `tessik-agent` integration tests.

use std::fs;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
use tessik_agent::rpc::connection::RpcConnection;
use tessik_agent::rpc::limits::RpcLimits;

pub const TIMEOUT: Duration = Duration::from_secs(10);

pub fn scenario_connection(
    scenario: &Value,
    limits: RpcLimits,
) -> (RpcConnection, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("scenario.json");
    fs::write(
        &path,
        serde_json::to_vec(scenario).expect("serialize scenario"),
    )
    .expect("write scenario");
    let mut command = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"));
    command.arg(&path).env_remove("TESSIK_OMP_STANDIN_SCENARIO");
    let connection = RpcConnection::spawn(command, limits).expect("spawn connection");
    (connection, dir)
}

pub fn recv_one(connection: &RpcConnection) -> Value {
    connection
        .recv_frame_timeout(TIMEOUT)
        .expect("recv frame")
        .expect("frame within timeout")
}
