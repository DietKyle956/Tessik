use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use tessik_contract::{
    ActorKind, CARD_ACTION_LABEL_MAX_CHARS, CARD_ACTIONS_MAX, CARD_BODY_MAX_BYTES,
    CARD_BODY_SCRIPTS_MAX, CARD_BRIDGE_VALUE_MAX_BYTES, CARD_CHECKS_MAX,
    CARD_EVIDENCE_TEXT_MAX_BYTES, CARD_EXPAND_STATE_MAX_BYTES, CARD_MESSAGE_BODY_MAX_BYTES,
    CARD_MOUNTED_FRAMES_MAX, CARD_PENDING_READS_MAX, CARD_PICTURES_MAX, CARD_QUESTIONS_MAX,
    CARD_TITLE_MAX_CHARS, Card, CardAction, CardActionAuthoring, CardAuthor, CardAuthoring,
    CardCreatedEvent, CardEffect, CardRevision, CardSnapshot, CardStatus, ClientFrame,
    ClientFrameKind, Command, CommandRequest, CommandResponse, CommandResult, EVENT_CARD_CREATED,
    EVENT_HUB_NAME_SET, ErrorBody, ErrorCode, ErrorEnvelope, ErrorFrame, Event, EventActor,
    EventFrame, EventPayload, EventRefs, EventsResponse, HelloFrame, HubNameSet, HubNameSetEvent,
    MetaResponse, PROTOCOL_VERSION, ResyncReason, ResyncRequiredFrame, Sequence, ServerFrame,
    ServerFrameKind, Settings, Snapshot, StreamFrame, StreamTopic, StreamTopicKind,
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

fn invalid_fixture_path(name: &str) -> PathBuf {
    fixture_path("invalid").join(name)
}

fn read_invalid_fixture(name: &str) -> String {
    fs::read_to_string(invalid_fixture_path(name)).expect("invalid fixture must exist")
}

fn invalid_fixture_names() -> BTreeSet<String> {
    fs::read_dir(fixture_path("invalid"))
        .expect("invalid fixture directory must exist")
        .map(|entry| {
            entry
                .expect("invalid fixture entry")
                .file_name()
                .into_string()
                .expect("fixture name is UTF-8")
        })
        .filter(|name| name.ends_with(".json"))
        .collect()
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

#[test]
fn card_fixture_round_trips_and_matches_literals() {
    let card: Card = assert_canonical_round_trip("card.json");
    assert_eq!(card.id, "0190d8f0-0000-7000-8000-000000000101");
    assert_eq!(
        card.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        card.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(card.drone_id, None);
    assert_eq!(
        card.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(card.author, CardAuthor::Host);
    assert_eq!(card.title, "Could not reach DeepSeek");
    assert_eq!(card.status, CardStatus::Open);
    assert_eq!(
        card.current_revision_id,
        "0190d8f0-0000-7000-8000-000000000102"
    );
    assert_eq!(card.read_at, None);
    assert_eq!(card.answered_at, None);
    assert_eq!(card.withdrawn_at, None);
    assert_eq!(card.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(card.updated_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(card.actions.len(), 2);

    let effect_action = &card.actions[0];
    assert_eq!(effect_action.id, "action_retry");
    assert_eq!(effect_action.label, "Try again");
    assert_eq!(effect_action.default, None);
    assert_eq!(effect_action.danger, Some(false));
    assert_eq!(effect_action.declines, Some(false));
    assert_eq!(effect_action.effect, Some(CardEffect::RetryTurn));

    let reply_action = &card.actions[1];
    assert_eq!(reply_action.id, "action_wait");
    assert_eq!(reply_action.label, "Keep waiting");
    assert_eq!(reply_action.default, Some(true));
    assert_eq!(reply_action.danger, None);
    assert_eq!(reply_action.declines, None);
    assert_eq!(reply_action.effect, None);

    // Non-empty actions make this fixture a decision.
    assert!(!card.actions.is_empty());

    let value = serde_json::to_value(&card).expect("card must encode");
    let object = value.as_object().expect("card encodes as object");
    assert!(!object.contains_key("kind"));
    assert!(!object.contains_key("body"));
    assert!(!object.contains_key("evidence"));
}

#[test]
fn card_note_fixture_round_trips_and_matches_literals() {
    let card: Card = assert_canonical_round_trip("card_note.json");
    assert_eq!(card.id, "0190d8f0-0000-7000-8000-000000000111");
    assert_eq!(card.author, CardAuthor::Mind);
    assert_eq!(card.status, CardStatus::Open);
    assert_eq!(card.title, "Plan ready");
    assert_eq!(card.read_at.as_deref(), Some("2026-12-16T16:52:00.000Z"));
    assert_eq!(card.answered_at, None);
    assert_eq!(card.withdrawn_at, None);
    assert_eq!(card.drone_id, None);
    assert_eq!(card.session_id, None);
    assert!(card.actions.is_empty());
    // Empty actions make this fixture a note.
}

#[test]
fn card_revision_fixture_round_trips_and_matches_literals() {
    let revision: CardRevision = assert_canonical_round_trip("card_revision.json");
    assert_eq!(revision.revision_id, "0190d8f0-0000-7000-8000-000000000102");
    assert_eq!(revision.card_id, "0190d8f0-0000-7000-8000-000000000101");
    assert_eq!(revision.body, "<p>Try again when ready.</p>");
    assert_eq!(
        revision.sha256,
        "4a8f86f0736c35aa5f61fb30e6f12374fab3bf969893c539e087f499cfa6962a"
    );
    assert_eq!(revision.revision_number, sequence(1));
    assert_eq!(revision.created_at, "2026-12-16T16:50:20.617Z");
}

#[test]
fn card_action_fixture_round_trips_and_matches_literals() {
    let action: CardAction = assert_canonical_round_trip("card_action.json");
    assert_eq!(action.id, "action_open_settings");
    assert_eq!(action.label, "Open Settings");
    assert_eq!(action.default, Some(true));
    assert_eq!(action.danger, Some(false));
    assert_eq!(action.declines, Some(false));
    assert_eq!(action.effect, Some(CardEffect::OpenProviderSettings));
}

#[test]
fn card_effect_fixture_round_trips_and_matches_literals() {
    let effect: CardEffect = assert_canonical_round_trip("card_effect.json");
    assert_eq!(effect, CardEffect::RetryTurn);
    assert_eq!(
        serde_json::to_string(&effect).expect("effect must encode"),
        r#"{"type":"retry_turn"}"#
    );
}

#[test]
fn card_snapshot_fixture_round_trips_and_matches_literals() {
    let snapshot: CardSnapshot = assert_canonical_round_trip("card_snapshot.json");
    assert_eq!(snapshot.id, "0190d8f0-0000-7000-8000-000000000121");
    assert_eq!(snapshot.project_id, None);
    assert_eq!(snapshot.task_id, None);
    assert_eq!(snapshot.drone_id, None);
    assert_eq!(snapshot.session_id, None);
    assert_eq!(snapshot.author, CardAuthor::Host);
    assert_eq!(snapshot.title, "Snapshot card");
    assert_eq!(snapshot.status, CardStatus::Open);
    assert_eq!(
        snapshot.current_revision_id,
        "0190d8f0-0000-7000-8000-000000000122"
    );
    assert_eq!(snapshot.actions.len(), 1);
    assert_eq!(snapshot.actions[0].id, "action_acknowledge");
    assert_eq!(snapshot.actions[0].default, Some(true));
    assert_eq!(snapshot.read_at, None);
    assert_eq!(snapshot.answered_at, None);
    assert_eq!(snapshot.withdrawn_at, None);
    assert_eq!(snapshot.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(snapshot.updated_at, "2026-12-16T16:50:20.617Z");

    let value = serde_json::to_value(&snapshot).expect("snapshot must encode");
    let object = value.as_object().expect("snapshot encodes as object");
    assert!(!object.contains_key("kind"));
    assert!(!object.contains_key("body"));
    assert!(!object.contains_key("evidence"));
}

#[test]
fn card_created_event_fixture_round_trips_and_matches_literals() {
    let event: CardCreatedEvent = assert_canonical_round_trip("card_created_event.json");
    assert_eq!(event.seq, sequence(1));
    assert_eq!(event.event_type, EVENT_CARD_CREATED);
    assert_eq!(event.event_type, "card_created");
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(
        event.refs.card_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000101")
    );
    assert_eq!(
        event.refs.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        event.refs.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(
        event.refs.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(event.refs.drone_id, None);
    assert_eq!(
        event.payload.card_id,
        "0190d8f0-0000-7000-8000-000000000101"
    );
    assert_eq!(
        event.payload.revision_id,
        "0190d8f0-0000-7000-8000-000000000102"
    );
    assert_eq!(event.payload.title, "Could not reach DeepSeek");
    assert_eq!(event.payload.status, CardStatus::Open);
}

#[test]
fn card_wire_types_tolerate_unknown_fields_on_decode() {
    let card_value = fixture_value("card.json");
    let mut mutated = card_value.clone();
    mutated["kind"] = serde_json::json!("decision");
    mutated["body"] = serde_json::json!("ignored");
    mutated["evidence"] = serde_json::json!({"ignored": true});
    mutated["futureCardField"] = serde_json::json!({"nested": true});
    mutated["actions"][0]["futureActionField"] = serde_json::json!(true);
    mutated["actions"][0]["effect"]["futureEffectField"] = serde_json::json!("ignored");
    let card: Card = serde_json::from_value(mutated).expect("unknown card fields must be ignored");
    assert_eq!(
        card,
        decode_fixture::<Card>("card.json"),
        "unknown fields must not change decoded Card"
    );

    let mut revision_value = fixture_value("card_revision.json");
    revision_value["futureRevisionField"] = serde_json::json!([1, 2, 3]);
    let revision: CardRevision =
        serde_json::from_value(revision_value).expect("unknown revision fields must be ignored");
    assert_eq!(
        revision,
        decode_fixture::<CardRevision>("card_revision.json")
    );

    let effect: CardEffect =
        serde_json::from_str(r#"{"type":"retry_turn","futureEffectField":{"ignored":true}}"#)
            .expect("unknown effect fields must be ignored");
    assert_eq!(effect, CardEffect::RetryTurn);

    let mut action_value = fixture_value("card_action.json");
    action_value["futureActionFlag"] = serde_json::json!("ignored");
    action_value["effect"]["futureEffectField"] = serde_json::json!(1);
    let action: CardAction =
        serde_json::from_value(action_value).expect("unknown action fields must be ignored");
    assert_eq!(action, decode_fixture::<CardAction>("card_action.json"));

    let mut snapshot_value = fixture_value("card_snapshot.json");
    snapshot_value["futureSnapshotField"] = serde_json::json!(true);
    snapshot_value["actions"][0]["futureActionField"] = serde_json::json!("ignored");
    let snapshot: CardSnapshot =
        serde_json::from_value(snapshot_value).expect("unknown snapshot fields must be ignored");
    assert_eq!(
        snapshot,
        decode_fixture::<CardSnapshot>("card_snapshot.json")
    );

    let mut event_value = fixture_value("card_created_event.json");
    event_value["futureEventField"] = serde_json::json!(1);
    event_value["actor"]["futureActorField"] = serde_json::json!("ignored");
    event_value["refs"]["futureRefId"] = serde_json::json!("ignored");
    event_value["payload"]["futurePayloadField"] = serde_json::json!(true);
    let event: CardCreatedEvent =
        serde_json::from_value(event_value).expect("unknown event fields must be ignored");
    assert_eq!(
        event,
        decode_fixture::<CardCreatedEvent>("card_created_event.json")
    );
}

#[test]
fn card_has_no_kind_field_and_actions_derive_decision_or_note() {
    let mut value = fixture_value("card.json");
    value["kind"] = serde_json::json!("note");
    let decoded: Card = serde_json::from_value(value).expect("kind field must be ignored");
    assert_eq!(decoded, decode_fixture::<Card>("card.json"));

    // Exhaustive destructuring proves Card has exactly these wire fields and
    // no `kind`, `body`, or `evidence` field.
    let Card {
        id: _,
        project_id: _,
        task_id: _,
        drone_id: _,
        session_id: _,
        author: _,
        title: _,
        status: _,
        current_revision_id: _,
        actions: _,
        read_at: _,
        answered_at: _,
        withdrawn_at: _,
        created_at: _,
        updated_at: _,
    } = decoded.clone();

    let encoded = serde_json::to_value(&decoded).expect("card must encode");
    assert!(!encoded.as_object().expect("object").contains_key("kind"));

    let decision = decode_fixture::<Card>("card.json");
    let note = decode_fixture::<Card>("card_note.json");
    assert!(!decision.actions.is_empty());
    assert!(note.actions.is_empty());
}

#[test]
fn card_author_and_status_wire_strings_match_documented_values() {
    let authors = [
        (CardAuthor::Mind, "mind"),
        (CardAuthor::Drone, "drone"),
        (CardAuthor::Host, "host"),
    ];
    for (author, wire) in authors {
        let value = serde_json::to_value(author).expect("author must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: CardAuthor = serde_json::from_value(value).expect("author must deserialize");
        assert_eq!(decoded, author);
    }

    let statuses = [
        (CardStatus::Open, "open"),
        (CardStatus::Answered, "answered"),
        (CardStatus::Withdrawn, "withdrawn"),
    ];
    for (status, wire) in statuses {
        let value = serde_json::to_value(status).expect("status must serialize");
        assert_eq!(value, serde_json::Value::String(wire.to_string()));
        let decoded: CardStatus = serde_json::from_value(value).expect("status must deserialize");
        assert_eq!(decoded, status);
    }
}

#[test]
fn card_effect_variants_map_between_variant_and_wire_object() {
    let effects = [
        (CardEffect::OpenProviderSettings, "open_provider_settings"),
        (CardEffect::RetryTurn, "retry_turn"),
        (CardEffect::UseOtherProvider, "use_other_provider"),
        (CardEffect::StartNewSession, "start_new_session"),
    ];
    for (effect, wire) in effects {
        let value = serde_json::to_value(effect).expect("effect must serialize");
        assert_eq!(value, serde_json::json!({ "type": wire }));
        let encoded = serde_json::to_string(&effect).expect("effect must encode");
        assert_eq!(encoded, format!(r#"{{"type":"{wire}"}}"#));
        let decoded: CardEffect = serde_json::from_value(value).expect("effect must deserialize");
        assert_eq!(decoded, effect);
    }

    for invalid in [
        r#"{"type":"future_effect"}"#,
        r#"{"type":"retry_turn_extra"}"#,
        r#"{"type":1}"#,
        r#"{}"#,
        r#"{"content":{}}"#,
    ] {
        assert!(
            serde_json::from_str::<CardEffect>(invalid).is_err(),
            "invalid effect must fail: {invalid}"
        );
    }
}

#[test]
fn generic_event_decodes_card_created_fixture_preserving_payload() {
    let event: CardCreatedEvent = decode_fixture("card_created_event.json");
    let generic: Event = decode_fixture("card_created_event.json");
    assert_eq!(generic.seq, sequence(1));
    assert_eq!(generic.event_type, EVENT_CARD_CREATED);
    assert_eq!(generic.event_type, "card_created");
    assert_eq!(
        generic.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(generic.created_at, "2026-12-16T16:50:20.617Z");
    assert_eq!(generic.refs, event.refs);

    let payload = EventPayload::from_card_created(&event.payload);
    assert_eq!(payload.fields.len(), 4);
    assert_eq!(
        payload.fields.get("cardId"),
        Some(&serde_json::Value::String(event.payload.card_id.clone()))
    );
    assert_eq!(
        payload.fields.get("revisionId"),
        Some(&serde_json::Value::String(
            event.payload.revision_id.clone()
        ))
    );
    assert_eq!(
        payload.fields.get("title"),
        Some(&serde_json::Value::String(event.payload.title.clone()))
    );
    assert_eq!(
        payload.fields.get("status"),
        Some(&serde_json::Value::String("open".to_string()))
    );
    assert_eq!(generic.payload, payload);
    assert_eq!(
        serde_json::to_string(&generic.payload).expect("payload must encode"),
        serde_json::to_string(&fixture_value("card_created_event.json")["payload"])
            .expect("fixture payload must encode")
    );
}

#[test]
fn card_limit_constants_match_documented_values() {
    assert_eq!(CARD_BODY_MAX_BYTES, 65_536);
    assert_eq!(CARD_TITLE_MAX_CHARS, 200);
    assert_eq!(CARD_ACTION_LABEL_MAX_CHARS, 120);
    assert_eq!(CARD_ACTIONS_MAX, 4);
    assert_eq!(CARD_PICTURES_MAX, 12);
    assert_eq!(CARD_CHECKS_MAX, 32);
    assert_eq!(CARD_MESSAGE_BODY_MAX_BYTES, 8_192);
    assert_eq!(CARD_EVIDENCE_TEXT_MAX_BYTES, 4_096);
    assert_eq!(CARD_BODY_SCRIPTS_MAX, 32);
    assert_eq!(CARD_QUESTIONS_MAX, 64);
    assert_eq!(CARD_PENDING_READS_MAX, 16);
    assert_eq!(CARD_BRIDGE_VALUE_MAX_BYTES, 4_096);
    assert_eq!(CARD_EXPAND_STATE_MAX_BYTES, 4_096);
    assert_eq!(CARD_MOUNTED_FRAMES_MAX, 8);
}

#[test]
fn protocol_version_is_unchanged_and_independent_of_limits() {
    assert_eq!(PROTOCOL_VERSION, "1.0.0");
    let parts: Vec<u64> = PROTOCOL_VERSION
        .split('.')
        .map(|part| part.parse::<u64>().expect("protocol version part"))
        .collect();
    assert_eq!(parts, vec![1, 0, 0]);
    assert_eq!(parse_protocol_major(PROTOCOL_VERSION), Some(1));

    let limits = [
        CARD_BODY_MAX_BYTES,
        CARD_TITLE_MAX_CHARS,
        CARD_ACTION_LABEL_MAX_CHARS,
        CARD_ACTIONS_MAX,
        CARD_PICTURES_MAX,
        CARD_CHECKS_MAX,
        CARD_MESSAGE_BODY_MAX_BYTES,
        CARD_EVIDENCE_TEXT_MAX_BYTES,
        CARD_BODY_SCRIPTS_MAX,
        CARD_QUESTIONS_MAX,
        CARD_PENDING_READS_MAX,
        CARD_BRIDGE_VALUE_MAX_BYTES,
        CARD_EXPAND_STATE_MAX_BYTES,
        CARD_MOUNTED_FRAMES_MAX,
    ];
    for limit in limits {
        let limit_text = limit.to_string();
        assert!(!PROTOCOL_VERSION.contains(&limit_text));
        let limit_u64 = u64::try_from(limit).expect("limit fits u64");
        assert!(!parts.contains(&limit_u64));
    }
}

#[test]
fn card_authoring_accepts_adr_0007_shape_and_refuses_unknown_fields() {
    let valid = r#"{"projectId":"0190d8f0-0000-7000-8000-000000000003","taskId":"0190d8f0-0000-7000-8000-000000000004","droneId":null,"sessionId":"0190d8f0-0000-7000-8000-000000000002","title":"Check","body":"<p>Body</p>","actions":[{"id":"action_open","label":"Open Settings","default":true,"danger":false,"declines":false,"effect":{"type":"open_provider_settings"}}]}"#;
    let authoring: CardAuthoring =
        serde_json::from_str(valid).expect("ADR 0007 emit_card shape must parse");
    assert_eq!(
        authoring.project_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000003")
    );
    assert_eq!(
        authoring.task_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000004")
    );
    assert_eq!(authoring.drone_id, None);
    assert_eq!(
        authoring.session_id.as_deref(),
        Some("0190d8f0-0000-7000-8000-000000000002")
    );
    assert_eq!(authoring.title, "Check");
    assert_eq!(authoring.body, "<p>Body</p>");
    assert_eq!(authoring.actions.len(), 1);
    let action: &CardActionAuthoring = &authoring.actions[0];
    assert_eq!(action.id, "action_open");
    assert_eq!(action.label, "Open Settings");
    assert_eq!(action.default, Some(true));
    assert_eq!(action.danger, Some(false));
    assert_eq!(action.declines, Some(false));
    assert_eq!(action.effect, Some(CardEffect::OpenProviderSettings));

    let minimal: CardAuthoring = serde_json::from_str(r#"{"title":"Note","body":"Text"}"#)
        .expect("actions must default to empty list");
    assert_eq!(minimal.project_id, None);
    assert_eq!(minimal.task_id, None);
    assert_eq!(minimal.drone_id, None);
    assert_eq!(minimal.session_id, None);
    assert!(minimal.actions.is_empty());

    // Strict schema boundary: unknown fields (including caller-supplied
    // author/kind/note and unknown action flags), unknown effect kinds,
    // missing required fields, wrong types, and malformed JSON all fail here.
    for invalid in [
        r#"{"title":"T","body":"B","author":"host"}"#,
        r#"{"title":"T","body":"B","kind":"note"}"#,
        r#"{"title":"T","body":"B","note":true}"#,
        r#"{"title":"T","body":"B","futureField":1}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"urgent":true}]}"#,
        r#"{"title":"T","body":"B","actions":[{"id":"a","label":"A","default":true,"effect":{"type":"future_effect"}}]}"#,
        r#"{"body":"B"}"#,
        r#"{"title":"T"}"#,
        r#"{"title":"T","body":"B","actions":"nope"}"#,
        r#"{not json"#,
    ] {
        let error = serde_json::from_str::<CardAuthoring>(invalid)
            .expect_err("strict authoring schema must refuse input");
        assert!(!error.to_string().is_empty());
    }
}

#[test]
fn invalid_authoring_fixtures_are_split_between_schema_and_core_refusals() {
    // Refused at the strict schema parse boundary by `CardAuthoring` /
    // `CardActionAuthoring` (missing required field, unknown field, or
    // unknown effect tag).
    let schema_refused = [
        "card_missing_title.json",
        "card_note_with_actions.json",
        "card_unknown_effect.json",
        "card_unknown_flag.json",
        "card_caller_author.json",
    ];
    // Parse cleanly as `CardAuthoring` and are refused by `tessik-core`
    // semantic validation (bounds, action ids, defaults, effect author gate,
    // drone scope).
    let core_refused = [
        "card_oversized_title.json",
        "card_oversized_body.json",
        "card_duplicate_action_ids.json",
        "card_zero_defaults.json",
        "card_multiple_defaults.json",
        "card_too_many_actions.json",
        "card_oversized_label.json",
        "card_agent_effect.json",
        "card_invalid_drone_scope.json",
    ];

    for name in schema_refused {
        let raw = read_invalid_fixture(name);
        serde_json::from_str::<serde_json::Value>(&raw)
            .unwrap_or_else(|error| panic!("{name} must still be valid JSON: {error}"));
        let error = serde_json::from_str::<CardAuthoring>(&raw)
            .expect_err("schema-layer invalid fixture must fail parse");
        assert!(!error.to_string().is_empty(), "{name}");
    }

    for name in core_refused {
        let raw = read_invalid_fixture(name);
        serde_json::from_str::<serde_json::Value>(&raw)
            .unwrap_or_else(|error| panic!("{name} must be valid JSON: {error}"));
        let authoring: CardAuthoring = serde_json::from_str(&raw)
            .unwrap_or_else(|error| panic!("{name} must parse for core validation: {error}"));
        match name {
            "card_oversized_title.json" => {
                assert!(authoring.title.chars().count() > CARD_TITLE_MAX_CHARS);
            }
            "card_oversized_body.json" => {
                assert!(authoring.body.len() > CARD_BODY_MAX_BYTES);
            }
            "card_duplicate_action_ids.json" => {
                let ids: BTreeSet<&str> = authoring
                    .actions
                    .iter()
                    .map(|action| action.id.as_str())
                    .collect();
                assert!(ids.len() < authoring.actions.len());
            }
            "card_zero_defaults.json" => {
                assert_eq!(
                    authoring
                        .actions
                        .iter()
                        .filter(|action| action.default == Some(true))
                        .count(),
                    0
                );
            }
            "card_multiple_defaults.json" => {
                assert_eq!(
                    authoring
                        .actions
                        .iter()
                        .filter(|action| action.default == Some(true))
                        .count(),
                    2
                );
            }
            "card_too_many_actions.json" => {
                assert!(authoring.actions.len() > CARD_ACTIONS_MAX);
            }
            "card_oversized_label.json" => {
                assert!(
                    authoring
                        .actions
                        .iter()
                        .any(|action| action.label.chars().count() > CARD_ACTION_LABEL_MAX_CHARS)
                );
            }
            "card_agent_effect.json" => {
                assert!(
                    authoring
                        .actions
                        .iter()
                        .any(|action| action.effect.is_some())
                );
            }
            "card_invalid_drone_scope.json" => {
                assert!(authoring.drone_id.is_some());
                assert!(authoring.task_id.is_none());
            }
            other => panic!("unclassified core-refused fixture: {other}"),
        }
    }

    let expected: BTreeSet<String> = schema_refused
        .iter()
        .chain(core_refused.iter())
        .map(|name| (*name).to_string())
        .collect();
    let actual = invalid_fixture_names();
    assert_eq!(actual, expected);
}
