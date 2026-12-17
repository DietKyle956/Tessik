use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use tessik_contract::{ErrorBody, ErrorCode, ErrorEnvelope, MetaResponse, PROTOCOL_VERSION};

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/fixtures")
        .join(name)
}

fn read_fixture(name: &str) -> String {
    fs::read_to_string(fixture_path(name)).expect("fixture must exist")
}

fn assert_round_trip<T>(name: &str) -> T
where
    T: DeserializeOwned + Serialize,
{
    let raw = read_fixture(name);
    let trimmed = raw.strip_suffix('\n').expect("fixture ends with newline");
    assert!(!trimmed.contains('\n'), "fixture {name} must be one line");
    let decoded: T = serde_json::from_str(trimmed).expect("fixture must decode");
    let encoded = serde_json::to_string(&decoded).expect("value must encode");
    assert_eq!(encoded, trimmed, "round-trip mismatch for {name}");
    decoded
}

#[test]
fn meta_fixture_round_trips_and_matches_literals() {
    let meta: MetaResponse = assert_round_trip("meta.json");
    assert_eq!(meta.hub_name, "Tessik");
    assert_eq!(meta.protocol_version, "1.0.0");
    assert_eq!(meta.protocol_version, PROTOCOL_VERSION);
}

#[test]
fn error_fixture_round_trips_and_matches_literals() {
    let envelope: ErrorEnvelope = assert_round_trip("error.json");
    assert_eq!(
        envelope,
        ErrorEnvelope {
            error: ErrorBody {
                code: ErrorCode::InvalidCommand,
                message: "command is invalid".to_string(),
                request_id: Some("0190d8f0-0000-7000-8000-000000000000".to_string()),
                retryable: false,
            },
        }
    );
}

#[test]
fn error_without_request_id_fixture_round_trips_and_matches_literals() {
    let envelope: ErrorEnvelope = assert_round_trip("error_without_request_id.json");
    assert_eq!(
        envelope,
        ErrorEnvelope {
            error: ErrorBody {
                code: ErrorCode::RateLimited,
                message: "too many requests".to_string(),
                request_id: None,
                retryable: true,
            },
        }
    );
}

#[test]
fn unknown_json_fields_are_ignored_on_decode() {
    let meta: MetaResponse = serde_json::from_str(
        r#"{"hubName":"Tessik","protocolVersion":"1.0.0","futureField":{"nested":true}}"#,
    )
    .expect("unknown fields must be ignored");
    assert_eq!(
        meta,
        MetaResponse {
            hub_name: "Tessik".to_string(),
            protocol_version: "1.0.0".to_string(),
        }
    );

    let envelope: ErrorEnvelope = serde_json::from_str(
        r#"{"error":{"code":"conflict","message":"already exists","requestId":"0190d8f0-0000-7000-8000-000000000000","retryable":false,"extra":"ignored"},"extraTop":1}"#,
    )
    .expect("unknown fields must be ignored");
    assert_eq!(
        envelope,
        ErrorEnvelope {
            error: ErrorBody {
                code: ErrorCode::Conflict,
                message: "already exists".to_string(),
                request_id: Some("0190d8f0-0000-7000-8000-000000000000".to_string()),
                retryable: false,
            },
        }
    );
}

#[test]
fn every_error_code_maps_between_variant_and_wire_string() {
    let table = [
        (ErrorCode::InvalidCommand, "invalid_command"),
        (ErrorCode::Unauthorized, "unauthorized"),
        (ErrorCode::Forbidden, "forbidden"),
        (ErrorCode::NotFound, "not_found"),
        (ErrorCode::Conflict, "conflict"),
        (ErrorCode::ProtocolIncompatible, "protocol_incompatible"),
        (ErrorCode::RateLimited, "rate_limited"),
        (ErrorCode::Internal, "internal"),
    ];

    for (code, wire) in table {
        let value = serde_json::to_value(&code).expect("must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: ErrorCode = serde_json::from_value(value).expect("must deserialize");
        assert_eq!(decoded, code);
    }
}
