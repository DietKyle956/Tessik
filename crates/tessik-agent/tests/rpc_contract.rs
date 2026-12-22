use std::time::Duration;

use tessik_agent::rpc::error::CommandKind;
use tessik_agent::rpc::limits::{
    ABORT_COMMAND_TIMEOUT, CONTROL_COMMAND_TIMEOUT, INBOUND_HIGH_WATER_BYTES,
    INBOUND_HIGH_WATER_FRAMES, INBOUND_LOW_WATER_BYTES, INBOUND_LOW_WATER_FRAMES,
    INBOUND_MAX_BYTES, INBOUND_MAX_FRAMES, MAX_CHUNK_BYTES, MAX_FRAME_BYTES,
    MAX_HOST_COMMAND_BYTES, MAX_IN_FLIGHT_REASSEMBLIES, MAX_REASSEMBLED_BYTES,
    OUTBOUND_QUEUE_CAPACITY, READY_TIMEOUT, RpcLimits,
};
use tessik_agent::rpc::protocol::{
    ABORT_FRAME_TYPE, ABORT_RESULT_FRAME_TYPE, CHUNK_COUNT_FIELD, CHUNK_DATA_FIELD, CHUNK_ID_FIELD,
    CHUNK_INDEX_FIELD, CHUNK_TOTAL_FIELD, COMPACT_FRAME_TYPE, COMPACT_RESULT_FRAME_TYPE,
    CONTROL_RESULT_FRAME_TYPES, ChunkDecodeError, ChunkEncodeError, ChunkFrame,
    FOLLOW_UP_FRAME_TYPE, FOLLOW_UP_RESULT_FRAME_TYPE, GET_STATE_FRAME_TYPE,
    GET_STATE_RESULT_FRAME_TYPE, HOST_TOOL_CALL_FRAME_TYPE, HOST_TOOL_CANCEL_FRAME_TYPE,
    HOST_TOOL_RESULT_FRAME_TYPE, HOST_TOOL_UPDATE_FRAME_TYPE, KNOWN_INBOUND_EVENT_FRAME_TYPES,
    NEGOTIATE_PROTOCOL_FRAME_TYPE, NEGOTIATE_PROTOCOL_RESULT_FRAME_TYPE,
    NEGOTIATED_PROTOCOL_VERSION, PROMPT_FRAME_TYPE, PROMPT_RESULT_FRAME_TYPE, READY_FRAME_TYPE,
    READY_PROTOCOL_VERSION, RPC_CHUNK_FRAME_TYPE, RPC_FRAME_ERROR_FRAME_TYPE,
    SESSION_SETTLED_FRAME_TYPE, SET_HOST_TOOLS_FRAME_TYPE, SET_HOST_TOOLS_RESULT_FRAME_TYPE,
    SET_MODEL_FRAME_TYPE, SET_MODEL_RESULT_FRAME_TYPE, SET_THINKING_LEVEL_FRAME_TYPE,
    SET_THINKING_LEVEL_RESULT_FRAME_TYPE, STEER_FRAME_TYPE, STEER_RESULT_FRAME_TYPE, chunk_frames,
    decode_chunk_frame, encode_chunk_frame, is_control_result_frame_type,
    is_known_inbound_event_frame,
};

#[test]
fn limits_constants_match_adr_0004() {
    assert_eq!(MAX_FRAME_BYTES, 1_048_576);
    assert_eq!(MAX_REASSEMBLED_BYTES, 67_108_864);
    assert_eq!(MAX_IN_FLIGHT_REASSEMBLIES, 64);
    assert_eq!(MAX_HOST_COMMAND_BYTES, 1_048_576);
    assert_eq!(MAX_CHUNK_BYTES, 262_144);
    assert_eq!(OUTBOUND_QUEUE_CAPACITY, 64);
    assert_eq!(INBOUND_HIGH_WATER_BYTES, 8 * 1024 * 1024);
    assert_eq!(INBOUND_HIGH_WATER_FRAMES, 1024);
    assert_eq!(INBOUND_LOW_WATER_BYTES, 4 * 1024 * 1024);
    assert_eq!(INBOUND_LOW_WATER_FRAMES, 512);
    assert_eq!(
        INBOUND_MAX_BYTES,
        INBOUND_HIGH_WATER_BYTES + MAX_FRAME_BYTES
    );
    assert_eq!(INBOUND_MAX_FRAMES, INBOUND_HIGH_WATER_FRAMES + 1);
    assert_eq!(CONTROL_COMMAND_TIMEOUT, Duration::from_secs(10));
    assert_eq!(READY_TIMEOUT, Duration::from_secs(10));
    assert_eq!(ABORT_COMMAND_TIMEOUT, Duration::from_secs(5));
    const { assert!(INBOUND_LOW_WATER_BYTES < INBOUND_HIGH_WATER_BYTES) };
    const { assert!(INBOUND_HIGH_WATER_BYTES < INBOUND_MAX_BYTES) };
    const { assert!(INBOUND_LOW_WATER_FRAMES < INBOUND_HIGH_WATER_FRAMES) };
    const { assert!(INBOUND_HIGH_WATER_FRAMES < INBOUND_MAX_FRAMES) };
}

#[test]
fn chunk_frames_round_trip_through_independent_base64_decode() {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::json;

    let payload = b"hello world";
    let frames = chunk_frames("chunk-1", payload, 4).expect("chunk payload");
    assert_eq!(frames.len(), 3);

    let mut decoded = Vec::new();
    for (expected_index, frame) in frames.iter().enumerate() {
        let chunk = decode_chunk_frame(frame).expect("valid chunk frame");
        assert_eq!(chunk.chunk_id, "chunk-1");
        assert_eq!(chunk.index, u32::try_from(expected_index).unwrap());
        assert_eq!(chunk.total, 3);
        let raw = STANDARD.decode(&chunk.data).expect("valid standard base64");
        assert!(raw.len() <= 4);
        decoded.extend_from_slice(&raw);
    }
    assert_eq!(decoded, payload);

    let empty = chunk_frames("empty", b"", 4).expect("empty payload");
    assert_eq!(
        empty,
        vec![json!({
            "type": "rpc_chunk",
            "chunkId": "empty",
            "index": 0,
            "total": 1,
            "data": "",
        })]
    );
    assert_eq!(
        decode_chunk_frame(&empty[0]).expect("empty chunk"),
        ChunkFrame {
            chunk_id: "empty".to_string(),
            index: 0,
            total: 1,
            data: String::new(),
        }
    );

    let max_size_payload = vec![0u8; MAX_CHUNK_BYTES + 1];
    let max_frames = chunk_frames("large", &max_size_payload, MAX_CHUNK_BYTES)
        .expect("boundary chunk size allowed");
    assert_eq!(max_frames.len(), 2);
    let first = decode_chunk_frame(&max_frames[0]).expect("first large chunk");
    let second = decode_chunk_frame(&max_frames[1]).expect("second large chunk");
    assert_eq!(STANDARD.decode(first.data).unwrap().len(), MAX_CHUNK_BYTES);
    assert_eq!(STANDARD.decode(second.data).unwrap().len(), 1);
}

#[test]
fn chunk_frames_rejects_zero_and_oversized_chunk_sizes() {
    assert_eq!(
        chunk_frames("id", b"payload", 0),
        Err(ChunkEncodeError::EmptyChunkSize)
    );
    assert_eq!(
        chunk_frames("id", b"payload", MAX_CHUNK_BYTES + 1),
        Err(ChunkEncodeError::ChunkSizeTooLarge)
    );
    assert_eq!(
        chunk_frames("id", b"payload", usize::MAX),
        Err(ChunkEncodeError::ChunkSizeTooLarge)
    );
    assert_std_error(&ChunkEncodeError::EmptyChunkSize);
    assert_std_error(&ChunkEncodeError::ChunkSizeTooLarge);
}

fn assert_std_error(error: &impl std::error::Error) {
    assert!(!error.to_string().is_empty());
}

#[test]
fn chunk_decode_and_encode_round_trip_and_ignore_extra_fields() {
    use serde_json::json;

    let value = json!({
        "type": "rpc_chunk",
        "chunkId": "chunk-1",
        "index": 1,
        "total": 3,
        "data": "aGVsbG8=",
        "extra": { "ignored": true },
    });
    let chunk = decode_chunk_frame(&value).expect("valid chunk");
    assert_eq!(
        chunk,
        ChunkFrame {
            chunk_id: "chunk-1".to_string(),
            index: 1,
            total: 3,
            data: "aGVsbG8=".to_string(),
        }
    );
    let encoded = encode_chunk_frame(&chunk);
    assert_eq!(
        encoded,
        json!({
            "type": "rpc_chunk",
            "chunkId": "chunk-1",
            "index": 1,
            "total": 3,
            "data": "aGVsbG8=",
        })
    );
    assert_eq!(decode_chunk_frame(&encoded).expect("round trip"), chunk);
}

#[test]
fn chunk_decode_rejects_missing_unsupported_and_invalid_fields() {
    use serde_json::json;

    let base = json!({
        "type": "rpc_chunk",
        "chunkId": "c",
        "index": 0,
        "total": 1,
        "data": "",
    });

    assert_eq!(
        decode_chunk_frame(&json!("not-an-object")),
        Err(ChunkDecodeError::InvalidField)
    );

    for field in ["type", "chunkId", "index", "total", "data"] {
        let mut value = base.clone();
        value.as_object_mut().expect("object").remove(field);
        assert_eq!(
            decode_chunk_frame(&value),
            Err(ChunkDecodeError::MissingField),
            "missing {field}"
        );
    }

    let mut unsupported = base.clone();
    unsupported["type"] = json!("message_end");
    assert_eq!(
        decode_chunk_frame(&unsupported),
        Err(ChunkDecodeError::UnsupportedFrameType)
    );

    for (label, value) in [
        ("type non-string", {
            let mut value = base.clone();
            value["type"] = json!(2);
            value
        }),
        ("empty chunkId", {
            let mut value = base.clone();
            value["chunkId"] = json!("");
            value
        }),
        ("chunkId non-string", {
            let mut value = base.clone();
            value["chunkId"] = json!(7);
            value
        }),
        ("data non-string", {
            let mut value = base.clone();
            value["data"] = json!(["a"]);
            value
        }),
        ("negative index", {
            let mut value = base.clone();
            value["index"] = json!(-1);
            value
        }),
        ("fractional index", {
            let mut value = base.clone();
            value["index"] = json!(0.5);
            value
        }),
        ("string index", {
            let mut value = base.clone();
            value["index"] = json!("0");
            value
        }),
        ("index overflow", {
            let mut value = base.clone();
            value["index"] = json!(u64::from(u32::MAX) + 1);
            value
        }),
        ("zero total", {
            let mut value = base.clone();
            value["total"] = json!(0);
            value
        }),
        ("negative total", {
            let mut value = base.clone();
            value["total"] = json!(-1);
            value
        }),
        ("total overflow", {
            let mut value = base.clone();
            value["total"] = json!(u64::from(u32::MAX) + 1);
            value
        }),
        ("index equals total", {
            let mut value = base.clone();
            value["index"] = json!(1);
            value["total"] = json!(1);
            value
        }),
        ("index exceeds total", {
            let mut value = base.clone();
            value["index"] = json!(2);
            value["total"] = json!(2);
            value
        }),
    ] {
        assert_eq!(
            decode_chunk_frame(&value),
            Err(ChunkDecodeError::InvalidField),
            "{label}"
        );
    }

    assert_std_error(&ChunkDecodeError::MissingField);
    assert_std_error(&ChunkDecodeError::InvalidField);
    assert_std_error(&ChunkDecodeError::UnsupportedFrameType);
    assert_std_error(&ChunkDecodeError::ConflictingCountFields);
}

#[test]
fn chunk_decode_accepts_omp_count_alias_and_rejects_conflicting_counts() {
    use serde_json::json;

    let omp_value = json!({
        "type": "rpc_chunk",
        "chunkId": "omp-1",
        "index": 1,
        "count": 3,
        "byteLength": 4096,
        "data": "aGVsbG8=",
    });
    let chunk = decode_chunk_frame(&omp_value).expect("OMP count alias accepted");
    assert_eq!(
        chunk,
        ChunkFrame {
            chunk_id: "omp-1".to_string(),
            index: 1,
            total: 3,
            data: "aGVsbG8=".to_string(),
        }
    );

    let agreeing = json!({
        "type": "rpc_chunk",
        "chunkId": "both-1",
        "index": 0,
        "total": 2,
        "count": 2,
        "data": "",
    });
    assert_eq!(
        decode_chunk_frame(&agreeing)
            .expect("agreeing total and count accepted")
            .total,
        2
    );

    let conflict = json!({
        "type": "rpc_chunk",
        "chunkId": "conflict-1",
        "index": 0,
        "total": 2,
        "count": 3,
        "data": "",
    });
    assert_eq!(
        decode_chunk_frame(&conflict),
        Err(ChunkDecodeError::ConflictingCountFields)
    );

    let missing_both = json!({
        "type": "rpc_chunk",
        "chunkId": "missing-1",
        "index": 0,
        "data": "",
    });
    assert_eq!(
        decode_chunk_frame(&missing_both),
        Err(ChunkDecodeError::MissingField)
    );

    for (label, value) in [
        ("count non-integer", {
            let mut value = omp_value.clone();
            value["count"] = json!("3");
            value
        }),
        ("count overflow", {
            let mut value = omp_value.clone();
            value["count"] = json!(u64::from(u32::MAX) + 1);
            value
        }),
        ("count zero", {
            let mut value = omp_value.clone();
            value["count"] = json!(0);
            value
        }),
        ("index equals count", {
            let mut value = omp_value.clone();
            value["index"] = json!(3);
            value
        }),
    ] {
        assert_eq!(
            decode_chunk_frame(&value),
            Err(ChunkDecodeError::InvalidField),
            "{label}"
        );
    }
}

#[test]
fn protocol_frame_constants_match_rpc_v2() {
    assert_eq!(READY_FRAME_TYPE, "ready");
    assert_eq!(NEGOTIATE_PROTOCOL_FRAME_TYPE, "negotiate_protocol");
    assert_eq!(
        NEGOTIATE_PROTOCOL_RESULT_FRAME_TYPE,
        "negotiate_protocol_result"
    );
    assert_eq!(GET_STATE_FRAME_TYPE, "get_state");
    assert_eq!(GET_STATE_RESULT_FRAME_TYPE, "get_state_result");
    assert_eq!(SET_HOST_TOOLS_FRAME_TYPE, "set_host_tools");
    assert_eq!(SET_HOST_TOOLS_RESULT_FRAME_TYPE, "set_host_tools_result");
    assert_eq!(ABORT_FRAME_TYPE, "abort");
    assert_eq!(ABORT_RESULT_FRAME_TYPE, "abort_result");
    assert_eq!(PROMPT_FRAME_TYPE, "prompt");
    assert_eq!(STEER_FRAME_TYPE, "steer");
    assert_eq!(STEER_RESULT_FRAME_TYPE, "steer_result");
    assert_eq!(FOLLOW_UP_FRAME_TYPE, "follow_up");
    assert_eq!(FOLLOW_UP_RESULT_FRAME_TYPE, "follow_up_result");
    assert_eq!(COMPACT_FRAME_TYPE, "compact");
    assert_eq!(COMPACT_RESULT_FRAME_TYPE, "compact_result");
    assert_eq!(SET_MODEL_FRAME_TYPE, "set_model");
    assert_eq!(SET_MODEL_RESULT_FRAME_TYPE, "set_model_result");
    assert_eq!(SET_THINKING_LEVEL_FRAME_TYPE, "set_thinking_level");
    assert_eq!(
        SET_THINKING_LEVEL_RESULT_FRAME_TYPE,
        "set_thinking_level_result"
    );
    assert_eq!(RPC_CHUNK_FRAME_TYPE, "rpc_chunk");
    assert_eq!(RPC_FRAME_ERROR_FRAME_TYPE, "rpc_frame_error");
    assert_eq!(HOST_TOOL_CALL_FRAME_TYPE, "host_tool_call");
    assert_eq!(HOST_TOOL_RESULT_FRAME_TYPE, "host_tool_result");
    assert_eq!(HOST_TOOL_UPDATE_FRAME_TYPE, "host_tool_update");
    assert_eq!(HOST_TOOL_CANCEL_FRAME_TYPE, "host_tool_cancel");
    assert_eq!(PROMPT_RESULT_FRAME_TYPE, "prompt_result");
    assert_eq!(SESSION_SETTLED_FRAME_TYPE, "session_settled");
    assert_eq!(READY_PROTOCOL_VERSION, 1);
    assert_eq!(NEGOTIATED_PROTOCOL_VERSION, 2);
    assert_eq!(CHUNK_ID_FIELD, "chunkId");
    assert_eq!(CHUNK_INDEX_FIELD, "index");
    assert_eq!(CHUNK_TOTAL_FIELD, "total");
    assert_eq!(CHUNK_COUNT_FIELD, "count");
    assert_eq!(CHUNK_DATA_FIELD, "data");
}

#[test]
fn known_inbound_event_frame_types_are_classified() {
    assert_eq!(
        KNOWN_INBOUND_EVENT_FRAME_TYPES,
        [
            "ready",
            "host_tool_call",
            "host_tool_update",
            "host_tool_cancel",
            "prompt_result",
            "session_settled",
            "agent_start",
            "agent_end",
            "turn_start",
            "turn_end",
            "message_start",
            "message_update",
            "message_end",
            "tool_execution_start",
            "tool_execution_update",
            "tool_execution_end",
            "auto_compaction_start",
            "auto_compaction_end",
            "auto_retry_start",
            "auto_retry_end",
            "model_changed",
            "queue_update",
            "notice",
        ]
    );
    for frame_type in KNOWN_INBOUND_EVENT_FRAME_TYPES {
        assert!(is_known_inbound_event_frame(frame_type), "{frame_type}");
    }
    for frame_type in [
        "unknown_event",
        "negotiate_protocol",
        "READY",
        "",
        "prompt",
        "steer",
        "follow_up",
        "compact",
        "set_model",
        "set_thinking_level",
        "steer_result",
        "follow_up_result",
        "compact_result",
        "set_model_result",
        "set_thinking_level_result",
    ] {
        assert!(!is_known_inbound_event_frame(frame_type), "{frame_type}");
    }
}

#[test]
fn control_result_frame_types_are_classified() {
    assert_eq!(
        CONTROL_RESULT_FRAME_TYPES,
        [
            "negotiate_protocol_result",
            "get_state_result",
            "set_host_tools_result",
            "abort_result",
            "steer_result",
            "follow_up_result",
            "compact_result",
            "set_model_result",
            "set_thinking_level_result",
        ]
    );
    for frame_type in CONTROL_RESULT_FRAME_TYPES {
        assert!(is_control_result_frame_type(frame_type), "{frame_type}");
    }
    for frame_type in [
        "negotiate_protocol",
        "ready",
        "rpc_chunk",
        "prompt_result",
        "unknown",
        "",
    ] {
        assert!(!is_control_result_frame_type(frame_type), "{frame_type}");
    }
}

#[test]
fn command_kind_maps_session_commands_and_displays_safely() {
    let cases = [
        ("prompt", CommandKind::Prompt),
        ("steer", CommandKind::Steer),
        ("follow_up", CommandKind::FollowUp),
        ("compact", CommandKind::Compact),
        ("set_model", CommandKind::SetModel),
        ("set_thinking_level", CommandKind::SetThinkingLevel),
    ];
    for (command_type, expected) in cases {
        let kind = CommandKind::from_command_type(command_type);
        assert_eq!(kind, expected, "{command_type}");
        assert_eq!(kind.command_type(), command_type, "{command_type}");
        assert_eq!(kind.to_string(), command_type, "{command_type}");
    }
    assert_eq!(
        CommandKind::from_command_type("custom").to_string(),
        "unknown command"
    );
}

#[test]
fn rpc_limits_default_mirrors_constants() {
    assert_eq!(
        RpcLimits::default(),
        RpcLimits {
            max_frame_bytes: MAX_FRAME_BYTES,
            max_reassembled_bytes: MAX_REASSEMBLED_BYTES,
            max_in_flight_reassemblies: MAX_IN_FLIGHT_REASSEMBLIES,
            max_host_command_bytes: MAX_HOST_COMMAND_BYTES,
            max_chunk_bytes: MAX_CHUNK_BYTES,
            outbound_queue_capacity: OUTBOUND_QUEUE_CAPACITY,
            inbound_high_water_bytes: INBOUND_HIGH_WATER_BYTES,
            inbound_high_water_frames: INBOUND_HIGH_WATER_FRAMES,
            inbound_low_water_bytes: INBOUND_LOW_WATER_BYTES,
            inbound_low_water_frames: INBOUND_LOW_WATER_FRAMES,
            inbound_max_bytes: INBOUND_MAX_BYTES,
            inbound_max_frames: INBOUND_MAX_FRAMES,
            control_command_timeout: CONTROL_COMMAND_TIMEOUT,
            ready_timeout: READY_TIMEOUT,
            abort_command_timeout: ABORT_COMMAND_TIMEOUT,
            max_pending_host_tool_calls: tessik_core::MAX_PENDING_HOST_TOOL_CALLS,
            host_tool_call_timeout: tessik_core::HOST_TOOL_CALL_TIMEOUT,
        }
    );
}
