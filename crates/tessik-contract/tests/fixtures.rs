use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use tessik_contract::{
    ActorKind, ClientFrame, ClientFrameKind, Command, CommandRequest, CommandResponse,
    CommandResult, EVENT_HUB_NAME_SET, ErrorBody, ErrorCode, ErrorEnvelope, ErrorFrame, Event,
    EventActor, EventFrame, EventPayload, EventRefs, EventsResponse, HelloFrame, HubNameSet,
    HubNameSetEvent, MetaResponse, PROTOCOL_VERSION, ResyncReason, ResyncRequiredFrame, Sequence,
    ServerFrame, ServerFrameKind, Settings, Snapshot, StreamFrame, StreamTopic, StreamTopicKind,
    SubscribeStreamFrame, UnsubscribeStreamFrame, WS_CLOSE_FORBIDDEN,
    WS_CLOSE_PROTOCOL_INCOMPATIBLE, WS_CLOSE_UNAUTHORIZED, WelcomeFrame, parse_protocol_major,
    protocol_major_matches,
};

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/fixtures")
        .join(name)
}

fn read_fixture(name: &str) -> String {
    fs::read_to_string(fixture_path(name)).expect("fixture must exist")
}

fn fixture_trimmed(name: &str) -> String {
    let raw = read_fixture(name);
    raw.strip_suffix('\n')
        .expect("fixture ends with newline")
        .to_string()
}

fn fixture_value(name: &str) -> serde_json::Value {
    serde_json::from_str(&fixture_trimmed(name)).expect("fixture must be valid JSON")
}

fn decode_fixture<T: DeserializeOwned>(name: &str) -> T {
    serde_json::from_str(&fixture_trimmed(name)).expect("fixture must decode")
}

fn sequence(value: u64) -> Sequence {
    Sequence::try_from(value).expect("seq fits in 53 bits")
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

/// Snapshot and event structs do not declare fields in fixture key order, so
/// canonicalize through `serde_json::Value` (whose object keys are sorted)
/// before comparing against the sorted-key fixture.
fn assert_canonical_round_trip<T>(name: &str) -> T
where
    T: DeserializeOwned + Serialize,
{
    let raw = read_fixture(name);
    let trimmed = raw.strip_suffix('\n').expect("fixture ends with newline");
    assert!(!trimmed.contains('\n'), "fixture {name} must be one line");
    let decoded: T = serde_json::from_str(trimmed).expect("fixture must decode");
    let value = serde_json::to_value(&decoded).expect("value must encode");
    let encoded = serde_json::to_string(&value).expect("value must encode");
    assert_eq!(encoded, trimmed, "canonical round-trip mismatch for {name}");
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
        (ErrorCode::UnsupportedTopic, "unsupported_topic"),
        (ErrorCode::SubscriptionLimit, "subscription_limit"),
        (ErrorCode::Internal, "internal"),
    ];

    for (code, wire) in table {
        let value = serde_json::to_value(&code).expect("must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: ErrorCode = serde_json::from_value(value).expect("must deserialize");
        assert_eq!(decoded, code);
    }
}

#[test]
fn snapshot_fixture_round_trips_and_matches_literals() {
    let snapshot: Snapshot = assert_canonical_round_trip("snapshot.json");
    assert_eq!(snapshot.protocol_version, "1.0.0");
    assert_eq!(snapshot.protocol_version, PROTOCOL_VERSION);
    assert_eq!(snapshot.record_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        snapshot.seq,
        Sequence::try_from(0_u64).expect("seq fits in 53 bits")
    );
    assert_eq!(snapshot.hub_name, "Tessik");
    assert!(snapshot.projects.is_empty());
    assert!(snapshot.tasks.is_empty());
    assert!(snapshot.drones.is_empty());
    assert!(snapshot.sessions.is_empty());
    assert!(snapshot.cards.is_empty());
    assert!(snapshot.devices.is_empty());
    assert!(snapshot.standing_directions.is_empty());
    assert_eq!(snapshot.settings, Settings::default());
    assert_eq!(
        serde_json::to_string(&snapshot.settings).expect("settings must encode"),
        "{}"
    );
}

#[test]
fn events_fixture_round_trips_and_matches_literals() {
    let response: EventsResponse = assert_canonical_round_trip("events.json");
    assert_eq!(response.events.len(), 1);
    let event = &response.events[0];
    assert_eq!(
        event.seq,
        Sequence::try_from(1_u64).expect("seq fits in 53 bits")
    );
    assert_eq!(event.event_type, "example_event");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.actor.kind, ActorKind::Host);
    assert_eq!(event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(event.refs, EventRefs::default());
    assert_eq!(event.refs.project_id, None);
    assert_eq!(event.refs.task_id, None);
    assert_eq!(event.refs.drone_id, None);
    assert_eq!(event.refs.card_id, None);
    assert_eq!(event.refs.session_id, None);
    assert_eq!(event.payload, EventPayload::empty());
}

#[test]
fn command_fixture_round_trips_and_matches_literals() {
    let request: CommandRequest = assert_canonical_round_trip("command.json");
    assert_eq!(request.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        request.command,
        Command::SetHubName(HubNameSet {
            hub_name: "Studio".to_string(),
        })
    );
    assert_eq!(
        serde_json::to_string(&request.command).expect("command must encode"),
        r#"{"type":"set_hub_name","content":{"hubName":"Studio"}}"#
    );
}

#[test]
fn command_response_fixture_round_trips_and_matches_literals() {
    let response: CommandResponse = assert_canonical_round_trip("command_response.json");
    assert_eq!(response.command_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(
        response.result,
        CommandResult::HubNameSet(HubNameSet {
            hub_name: "Studio".to_string(),
        })
    );
    assert_eq!(
        serde_json::to_string(&response.result).expect("result must encode"),
        r#"{"type":"hub_name_set","content":{"hubName":"Studio"}}"#
    );
}

#[test]
fn hub_name_set_event_fixture_round_trips_and_matches_literals() {
    let event: HubNameSetEvent = assert_canonical_round_trip("hub_name_set_event.json");
    assert_eq!(
        event.seq,
        Sequence::try_from(1_u64).expect("seq fits in 53 bits")
    );
    assert_eq!(event.event_type, EVENT_HUB_NAME_SET);
    assert_eq!(event.event_type, "hub_name_set");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(event.refs, EventRefs::default());
    assert_eq!(event.refs.project_id, None);
    assert_eq!(event.refs.task_id, None);
    assert_eq!(event.refs.drone_id, None);
    assert_eq!(event.refs.card_id, None);
    assert_eq!(event.refs.session_id, None);
    assert_eq!(
        event.payload,
        HubNameSet {
            hub_name: "Studio".to_string(),
        }
    );
}

#[test]
fn event_payload_from_hub_name_set_produces_single_hub_name_field() {
    let payload = EventPayload::from_hub_name_set(&HubNameSet {
        hub_name: "Studio".to_string(),
    });
    assert_eq!(payload.fields.len(), 1);
    assert_eq!(
        payload.fields.get("hubName"),
        Some(&serde_json::Value::String("Studio".to_string()))
    );
    assert_eq!(
        serde_json::to_string(&payload).expect("payload must encode"),
        r#"{"hubName":"Studio"}"#
    );
}

#[test]
fn generic_event_decodes_hub_name_set_fixture_preserving_payload() {
    let raw = read_fixture("hub_name_set_event.json");
    let trimmed = raw.strip_suffix('\n').expect("fixture ends with newline");
    let event: Event = serde_json::from_str(trimmed).expect("fixture must decode");
    assert_eq!(event.event_type, "hub_name_set");
    assert_eq!(
        event.payload.fields.get("hubName"),
        Some(&serde_json::Value::String("Studio".to_string()))
    );
    assert_eq!(
        event.payload,
        EventPayload::from_hub_name_set(&HubNameSet {
            hub_name: "Studio".to_string(),
        })
    );
}

#[test]
fn ws_hello_fixture_round_trips_and_matches_literals() {
    let frame: HelloFrame = assert_canonical_round_trip("ws_hello.json");
    assert_eq!(frame.kind, ClientFrameKind::Hello);
    assert_eq!(frame.after_seq, sequence(1234));
    assert_eq!(frame.protocol_version, PROTOCOL_VERSION);
    assert_eq!(frame.record_id, "0190d8f0-0000-7000-8000-000000000000");

    let union: ClientFrame = decode_fixture("ws_hello.json");
    assert_eq!(union, ClientFrame::Hello(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("hello frame must encode"),
        serde_json::json!({
            "afterSeq": 1234,
            "kind": "hello",
            "protocolVersion": "1.0.0",
            "recordId": "0190d8f0-0000-7000-8000-000000000000",
        })
    );
}

#[test]
fn ws_welcome_fixture_round_trips_and_matches_literals() {
    let frame: WelcomeFrame = assert_canonical_round_trip("ws_welcome.json");
    assert_eq!(frame.kind, ServerFrameKind::Welcome);
    assert_eq!(frame.protocol_version, PROTOCOL_VERSION);
    assert_eq!(frame.record_id, "0190d8f0-0000-7000-8000-000000000000");
    assert_eq!(frame.seq, sequence(1234));

    let union: ServerFrame = decode_fixture("ws_welcome.json");
    assert_eq!(union, ServerFrame::Welcome(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("welcome frame must encode"),
        serde_json::json!({
            "kind": "welcome",
            "protocolVersion": "1.0.0",
            "recordId": "0190d8f0-0000-7000-8000-000000000000",
            "seq": 1234,
        })
    );
}

#[test]
fn ws_event_fixture_round_trips_and_matches_literals() {
    let frame: EventFrame = assert_canonical_round_trip("ws_event.json");
    assert_eq!(frame.kind, ServerFrameKind::Event);
    assert_eq!(frame.event.seq, sequence(1235));
    assert_eq!(frame.event.event_type, "example_event");
    assert_eq!(
        frame.event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(frame.event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(
        frame.event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        frame.event.refs.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        frame.event.refs.drone_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000005")
    );
    assert_eq!(
        frame.event.refs.card_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000006")
    );
    assert_eq!(
        frame.event.refs.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(frame.event.payload, EventPayload::empty());

    let union: ServerFrame = decode_fixture("ws_event.json");
    assert_eq!(union, ServerFrame::Event(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("event frame must encode"),
        fixture_value("ws_event.json")
    );
}

#[test]
fn ws_error_fixture_round_trips_and_matches_literals() {
    let frame: ErrorFrame = assert_canonical_round_trip("ws_error.json");
    assert_eq!(frame.kind, ServerFrameKind::Error);
    assert_eq!(frame.error.code, ErrorCode::ProtocolIncompatible);
    assert_eq!(frame.error.message, "protocol version incompatible");
    assert_eq!(
        frame.error.request_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000000")
    );
    assert!(!frame.error.retryable);

    let union: ServerFrame = decode_fixture("ws_error.json");
    assert_eq!(union, ServerFrame::Error(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("error frame must encode"),
        fixture_value("ws_error.json")
    );
}

#[test]
fn ws_resync_required_fixture_round_trips_and_matches_literals() {
    let frame: ResyncRequiredFrame = assert_canonical_round_trip("ws_resync_required.json");
    assert_eq!(frame.kind, ServerFrameKind::ResyncRequired);
    assert_eq!(frame.reason, ResyncReason::RecordMismatch);

    let union: ServerFrame = decode_fixture("ws_resync_required.json");
    assert_eq!(union, ServerFrame::ResyncRequired(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("resync_required frame must encode"),
        serde_json::json!({
            "kind": "resync_required",
            "reason": "record_mismatch",
        })
    );
}

#[test]
fn ws_subscribe_stream_fixture_round_trips_and_matches_literals() {
    let frame: SubscribeStreamFrame = assert_canonical_round_trip("ws_subscribe_stream.json");
    assert_eq!(frame.kind, ClientFrameKind::SubscribeStream);
    assert_eq!(frame.stream_id, "0190d8f0-0000-7000-8000-000000000001");
    assert_eq!(
        frame.topic,
        StreamTopic::Session {
            session_id: "0190d8f0-0000-7000-8000-000000000002".to_string(),
        }
    );

    let union: ClientFrame = decode_fixture("ws_subscribe_stream.json");
    assert_eq!(union, ClientFrame::SubscribeStream(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("subscribe_stream frame must encode"),
        serde_json::json!({
            "kind": "subscribe_stream",
            "streamId": "0190d8f0-0000-7000-8000-000000000001",
            "topic": {
                "kind": "session",
                "sessionId": "0190d8f0-0000-7000-8000-000000000002",
            },
        })
    );
}

#[test]
fn ws_unsubscribe_stream_fixture_round_trips_and_matches_literals() {
    let frame: UnsubscribeStreamFrame = assert_canonical_round_trip("ws_unsubscribe_stream.json");
    assert_eq!(frame.kind, ClientFrameKind::UnsubscribeStream);
    assert_eq!(frame.stream_id, "0190d8f0-0000-7000-8000-000000000001");

    let union: ClientFrame = decode_fixture("ws_unsubscribe_stream.json");
    assert_eq!(union, ClientFrame::UnsubscribeStream(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("unsubscribe_stream frame must encode"),
        serde_json::json!({
            "kind": "unsubscribe_stream",
            "streamId": "0190d8f0-0000-7000-8000-000000000001",
        })
    );
}

#[test]
fn ws_stream_fixture_round_trips_and_matches_literals() {
    let frame: StreamFrame = assert_canonical_round_trip("ws_stream.json");
    assert_eq!(frame.kind, ServerFrameKind::Stream);
    assert_eq!(frame.stream_id, "0190d8f0-0000-7000-8000-000000000001");
    assert_eq!(frame.stream_seq, sequence(1));
    assert_eq!(frame.payload, EventPayload::empty());

    let union: ServerFrame = decode_fixture("ws_stream.json");
    assert_eq!(union, ServerFrame::Stream(frame));
    assert_eq!(
        serde_json::to_value(&union).expect("stream frame must encode"),
        serde_json::json!({
            "kind": "stream",
            "payload": {},
            "streamId": "0190d8f0-0000-7000-8000-000000000001",
            "streamSeq": 1,
        })
    );
}

#[test]
fn ws_frames_tolerate_unknown_fields_on_decode() {
    let hello: ClientFrame = serde_json::from_str(
        r#"{"afterSeq":1234,"kind":"hello","protocolVersion":"1.0.0","recordId":"0190d8f0-0000-7000-8000-000000000000","futureField":{"nested":true}}"#,
    )
    .expect("unknown fields must be ignored");
    assert_eq!(
        hello,
        ClientFrame::Hello(HelloFrame {
            after_seq: sequence(1234),
            kind: ClientFrameKind::Hello,
            protocol_version: "1.0.0".to_string(),
            record_id: "0190d8f0-0000-7000-8000-000000000000".to_string(),
        })
    );

    let error: ServerFrame = serde_json::from_str(
        r#"{"error":{"code":"protocol_incompatible","message":"protocol version incompatible","requestId":"0190d8f0-0000-7000-8000-000000000000","retryable":false,"extra":"ignored"},"kind":"error","extraTop":1}"#,
    )
    .expect("unknown fields must be ignored");
    assert_eq!(
        error,
        ServerFrame::Error(ErrorFrame {
            error: ErrorBody {
                code: ErrorCode::ProtocolIncompatible,
                message: "protocol version incompatible".to_string(),
                request_id: Some("0190d8f0-0000-7000-8000-000000000000".to_string()),
                retryable: false,
            },
            kind: ServerFrameKind::Error,
        })
    );
}

#[test]
fn ws_unknown_frame_kind_is_rejected() {
    assert!(serde_json::from_str::<ClientFrame>(r#"{"kind":"welcome"}"#).is_err());
    assert!(serde_json::from_str::<ServerFrame>(r#"{"kind":"hello"}"#).is_err());
    assert!(serde_json::from_str::<ClientFrame>(r#"{"afterSeq":0}"#).is_err());
}

#[test]
fn every_resync_reason_maps_between_variant_and_wire_string() {
    let table = [
        (ResyncReason::RecordMismatch, "record_mismatch"),
        (ResyncReason::InvalidCursor, "invalid_cursor"),
        (ResyncReason::CursorOutOfRange, "cursor_out_of_range"),
        (ResyncReason::GapDetected, "gap_detected"),
    ];

    for (reason, wire) in table {
        let value = serde_json::to_value(reason).expect("must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: ResyncReason = serde_json::from_value(value).expect("must deserialize");
        assert_eq!(decoded, reason);
    }

    assert_eq!(
        serde_json::to_value(StreamTopicKind::Session).expect("must serialize"),
        serde_json::Value::String("session".to_string())
    );
}

#[test]
fn ws_close_codes_match_documented_values() {
    assert_eq!(WS_CLOSE_PROTOCOL_INCOMPATIBLE, 4400);
    assert_eq!(WS_CLOSE_UNAUTHORIZED, 4401);
    assert_eq!(WS_CLOSE_FORBIDDEN, 4403);
}

#[test]
fn protocol_major_parsing_and_compatibility_match_documented_values() {
    assert_eq!(parse_protocol_major(PROTOCOL_VERSION), Some(1));
    assert_eq!(parse_protocol_major("1.0.0"), Some(1));
    assert_eq!(parse_protocol_major("1.9.9"), Some(1));
    assert_eq!(parse_protocol_major("2.0.0"), Some(2));
    assert_eq!(parse_protocol_major("10.2.3"), Some(10));

    for invalid in [
        "", "1", "1.0", "1.0.0.0", "a.0.0", "1..0", "1.0.x", " 1.0.0", "-1.0.0",
    ] {
        assert_eq!(parse_protocol_major(invalid), None, "invalid: {invalid:?}");
        assert!(!protocol_major_matches(invalid), "invalid: {invalid:?}");
    }

    assert!(protocol_major_matches("1.0.0"));
    assert!(protocol_major_matches("1.5.2"));
    assert!(!protocol_major_matches("0.9.9"));
    assert!(!protocol_major_matches("2.0.0"));
}
