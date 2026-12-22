use std::time::Duration;

use serde_json::{Value, json};
use tessik_agent::rpc::error::{
    ChunkErrorReason, CommandKind, FramingFailure, QueueDirection, RpcFailure,
};
use tessik_agent::rpc::frame::{FrameDecoder, encode_command_line};
use tessik_agent::rpc::limits::{MAX_FRAME_BYTES, RpcLimits};
use tessik_agent::rpc::protocol::chunk_frames;

fn collect_frames(decoder: &mut FrameDecoder) -> Vec<Result<Value, FramingFailure>> {
    let mut frames = Vec::new();
    while let Some(frame) = decoder.next_frame() {
        frames.push(frame);
    }
    frames
}

fn frame_of_len(len: usize) -> Vec<u8> {
    let prefix = b"{\"type\":\"ready\",\"pad\":\"";
    let suffix = b"\"}";
    assert!(len >= prefix.len() + suffix.len());
    let mut frame = Vec::with_capacity(len);
    frame.extend_from_slice(prefix);
    frame.resize(len - suffix.len(), b'a');
    frame.extend_from_slice(suffix);
    assert_eq!(frame.len(), len);
    frame
}

#[test]
fn decodes_newline_delimited_json_objects_and_tolerates_crlf() {
    let mut decoder = FrameDecoder::new(RpcLimits::default());
    decoder.feed(b"{\"type\":\"ready\",\"v\":1}\n{\"type\":\"get_state_result\",\"x\":2}\r\n");

    let frames = collect_frames(&mut decoder);
    assert_eq!(
        frames,
        vec![
            Ok(json!({"type": "ready", "v": 1})),
            Ok(json!({"type": "get_state_result", "x": 2})),
        ]
    );
    assert!(decoder.next_frame().is_none());
    assert!(decoder.finish().is_none());
}

#[test]
fn rejects_blank_line_as_malformed_json() {
    let mut decoder = FrameDecoder::new(RpcLimits::default());
    decoder.feed(b"\n");

    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::MalformedJson))
    );
    assert!(decoder.next_frame().is_none());
    assert!(decoder.finish().is_none());
}

#[test]
fn rejects_malformed_json_and_invalid_frame_shapes() {
    for bytes in [b"{not json\n".as_slice(), b"\n".as_slice()] {
        let mut decoder = FrameDecoder::new(RpcLimits::default());
        decoder.feed(bytes);
        assert_eq!(
            decoder.next_frame(),
            Some(Err(FramingFailure::MalformedJson))
        );
    }

    for bytes in [
        b"[]\n".as_slice(),
        b"\"ready\"\n".as_slice(),
        b"{\"type\":5}\n".as_slice(),
        b"{\"other\":1}\n".as_slice(),
    ] {
        let mut decoder = FrameDecoder::new(RpcLimits::default());
        decoder.feed(bytes);
        assert_eq!(
            decoder.next_frame(),
            Some(Err(FramingFailure::MalformedFrame))
        );
    }
}

#[test]
fn rpc_frame_error_maps_to_frame_error() {
    let mut decoder = FrameDecoder::new(RpcLimits::default());
    decoder.feed(b"{\"type\":\"rpc_frame_error\",\"code\":\"bad\"}\n");

    assert_eq!(decoder.next_frame(), Some(Err(FramingFailure::FrameError)));
    assert!(decoder.next_frame().is_none());
}

#[test]
fn emits_complete_frames_before_a_later_failure() {
    let mut decoder = FrameDecoder::new(RpcLimits::default());
    decoder.feed(b"{\"type\":\"ready\"}\n{broken\n{\"type\":\"late\"}\n");

    assert_eq!(decoder.next_frame(), Some(Ok(json!({"type": "ready"}))));
    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::MalformedJson))
    );
    assert!(decoder.next_frame().is_none());
}

#[test]
fn accepts_exactly_max_frame_bytes_and_rejects_oversize() {
    let mut decoder = FrameDecoder::new(RpcLimits::default());
    let mut exact = frame_of_len(MAX_FRAME_BYTES);
    exact.push(b'\n');
    decoder.feed(&exact);
    let frame = decoder
        .next_frame()
        .expect("exact limit frame emitted")
        .expect("exact limit frame valid");
    assert_eq!(frame.as_object().expect("object").len(), 2);

    let mut oversize = frame_of_len(MAX_FRAME_BYTES + 1);
    oversize.push(b'\n');
    let mut decoder = FrameDecoder::new(RpcLimits::default());
    decoder.feed(&oversize);
    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::OversizeFrame {
            limit_bytes: MAX_FRAME_BYTES,
            observed_bytes: MAX_FRAME_BYTES + 1,
        }))
    );
    assert!(decoder.next_frame().is_none());
    assert!(decoder.finish().is_none());
}

#[test]
fn fails_early_when_buffered_partial_line_exceeds_cap() {
    let limits = RpcLimits {
        max_frame_bytes: 32,
        ..Default::default()
    };
    let mut decoder = FrameDecoder::new(limits);
    decoder.feed(&frame_of_len(33));

    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::OversizeFrame {
            limit_bytes: 32,
            observed_bytes: 33,
        }))
    );
    assert!(decoder.next_frame().is_none());
}

#[test]
fn early_oversize_check_does_not_count_pending_trailing_cr() {
    let limits = RpcLimits {
        max_frame_bytes: 32,
        ..Default::default()
    };

    let mut exact_crlf = FrameDecoder::new(limits.clone());
    let mut exact = frame_of_len(32);
    exact.push(b'\r');
    exact_crlf.feed(&exact);
    assert!(exact_crlf.next_frame().is_none());
    exact_crlf.feed(b"\n");
    assert_eq!(
        exact_crlf.next_frame(),
        Some(Ok(json!({"type": "ready", "pad": "a".repeat(32 - 25)})))
    );

    let mut pending_cr = FrameDecoder::new(limits.clone());
    let mut oversize_pending_cr = frame_of_len(33);
    oversize_pending_cr.push(b'\r');
    pending_cr.feed(&oversize_pending_cr);
    assert_eq!(
        pending_cr.next_frame(),
        Some(Err(FramingFailure::OversizeFrame {
            limit_bytes: 32,
            observed_bytes: 33,
        }))
    );

    let mut newline_crlf = FrameDecoder::new(limits);
    let mut oversize_crlf = frame_of_len(33);
    oversize_crlf.extend_from_slice(b"\r\n");
    newline_crlf.feed(&oversize_crlf);
    assert_eq!(
        newline_crlf.next_frame(),
        Some(Err(FramingFailure::OversizeFrame {
            limit_bytes: 32,
            observed_bytes: 33,
        }))
    );
}

#[test]
fn prior_valid_frame_is_emitted_before_oversize_failure() {
    let limits = RpcLimits {
        max_frame_bytes: 32,
        ..Default::default()
    };
    let mut decoder = FrameDecoder::new(limits);
    let mut bytes = b"{\"type\":\"ready\"}\n".to_vec();
    bytes.extend_from_slice(&frame_of_len(33));
    decoder.feed(&bytes);

    assert_eq!(decoder.next_frame(), Some(Ok(json!({"type": "ready"}))));
    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::OversizeFrame {
            limit_bytes: 32,
            observed_bytes: 33,
        }))
    );
    assert!(decoder.next_frame().is_none());
}

#[test]
fn finish_reports_leftover_partial_line_as_incomplete_frame() {
    let mut decoder = FrameDecoder::new(RpcLimits::default());
    decoder.feed(b"{\"type\":\"ready\"");
    assert!(decoder.next_frame().is_none());

    assert_eq!(decoder.finish(), Some(Err(FramingFailure::IncompleteFrame)));
    assert!(decoder.finish().is_none());
    assert!(decoder.next_frame().is_none());
}

#[test]
fn encode_command_line_accepts_exact_limit_and_rejects_oversize() {
    let command = json!({"type": "abort"});
    let expected_line = b"{\"type\":\"abort\"}\n";

    let exact_limits = RpcLimits {
        max_host_command_bytes: 16,
        ..Default::default()
    };
    let encoded = encode_command_line(&exact_limits, &command).expect("exact limit accepted");
    assert_eq!(encoded, expected_line);
    assert!(!encoded[..encoded.len() - 1].contains(&b'\n'));

    let small_limits = RpcLimits {
        max_host_command_bytes: 15,
        ..Default::default()
    };
    assert_eq!(
        encode_command_line(&small_limits, &command),
        Err(FramingFailure::OversizeCommand {
            limit_bytes: 15,
            observed_bytes: 16,
        })
    );
}

fn feed_json_frame(decoder: &mut FrameDecoder, frame: &Value) {
    decoder.feed(&serde_json::to_vec(frame).expect("serialize test frame"));
    decoder.feed(b"\n");
}

fn omp_chunk_frames(chunk_id: &str, payload: &[u8], chunk_size: usize) -> Vec<Value> {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    if payload.is_empty() {
        return vec![json!({
            "type": "rpc_chunk",
            "chunkId": chunk_id,
            "index": 0,
            "count": 1,
            "byteLength": 0,
            "data": "",
        })];
    }
    let count = payload.len().div_ceil(chunk_size);
    payload
        .chunks(chunk_size)
        .enumerate()
        .map(|(index, bytes)| {
            json!({
                "type": "rpc_chunk",
                "chunkId": chunk_id,
                "index": index,
                "count": count,
                "byteLength": payload.len(),
                "data": STANDARD.encode(bytes),
            })
        })
        .collect()
}

#[test]
fn reassembles_omp_v2_count_chunk_frames_into_one_frame() {
    let payload = json!({"type": "get_state_result", "value": "omp-count-shape"});
    let payload_bytes = serde_json::to_vec(&payload).expect("serialize payload");
    let chunks = omp_chunk_frames("omp-count-1", &payload_bytes, 7);
    assert!(chunks.len() > 1);

    let mut decoder = FrameDecoder::new(RpcLimits::default());
    for chunk in &chunks[..chunks.len() - 1] {
        feed_json_frame(&mut decoder, chunk);
        assert!(decoder.next_frame().is_none());
    }
    feed_json_frame(&mut decoder, &chunks[chunks.len() - 1]);

    assert_eq!(decoder.next_frame(), Some(Ok(payload)));
    assert!(decoder.next_frame().is_none());
    assert!(decoder.finish().is_none());
}

#[test]
fn rejects_conflicting_total_and_count_fields_without_emitting_partial_frame() {
    let payload = json!({"type": "ready", "data": "0123456789"});
    let payload_bytes = serde_json::to_vec(&payload).expect("serialize payload");
    let chunks = omp_chunk_frames("conflict-id", &payload_bytes, 5);
    assert!(chunks.len() > 1);

    let mut decoder = FrameDecoder::new(RpcLimits::default());
    feed_json_frame(&mut decoder, &chunks[0]);
    assert!(decoder.next_frame().is_none());

    let mut conflicting = chunks[1].clone();
    conflicting["total"] = json!(99);
    feed_json_frame(&mut decoder, &conflicting);

    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::InvalidChunk {
            reason: ChunkErrorReason::ConflictingCountFields,
        }))
    );
    assert!(decoder.next_frame().is_none());
    assert!(decoder.finish().is_none());
}

#[test]
fn rejects_omp_chunks_with_missing_or_invalid_count_alias() {
    let cases = [
        (
            json!({"type": "rpc_chunk", "chunkId": "no-count", "index": 0, "data": ""}),
            ChunkErrorReason::MissingField,
        ),
        (
            json!({"type": "rpc_chunk", "chunkId": "zero-count", "index": 0, "count": 0, "data": ""}),
            ChunkErrorReason::InvalidField,
        ),
        (
            json!({"type": "rpc_chunk", "chunkId": "bad-count", "index": 0, "count": "2", "data": ""}),
            ChunkErrorReason::InvalidField,
        ),
        (
            json!({"type": "rpc_chunk", "chunkId": "out-of-range", "index": 2, "count": 2, "data": ""}),
            ChunkErrorReason::InvalidField,
        ),
        (
            json!({
                "type": "rpc_chunk",
                "chunkId": "conflict-only",
                "index": 0,
                "count": 2,
                "total": 3,
                "data": "",
            }),
            ChunkErrorReason::ConflictingCountFields,
        ),
    ];
    for (frame, reason) in cases {
        let mut decoder = FrameDecoder::new(RpcLimits::default());
        feed_json_frame(&mut decoder, &frame);
        assert_eq!(
            decoder.next_frame(),
            Some(Err(FramingFailure::InvalidChunk { reason }))
        );
        assert!(decoder.next_frame().is_none());
        assert!(decoder.finish().is_none());
    }
}

#[test]
fn reassembles_chunks_into_one_frame() {
    let payload = json!({"type": "get_state_result", "value": "abcdefgh"});
    let payload_bytes = serde_json::to_vec(&payload).expect("serialize payload");
    let chunks = chunk_frames("chunk-1", &payload_bytes, 7).expect("split chunks");
    assert!(chunks.len() > 1);

    let mut decoder = FrameDecoder::new(RpcLimits::default());
    for chunk in &chunks[..chunks.len() - 1] {
        feed_json_frame(&mut decoder, chunk);
        assert!(decoder.next_frame().is_none());
    }
    feed_json_frame(&mut decoder, &chunks[chunks.len() - 1]);

    assert_eq!(decoder.next_frame(), Some(Ok(payload)));
    assert!(decoder.next_frame().is_none());
    assert!(decoder.finish().is_none());
}

#[test]
fn reassembles_interleaved_chunk_ids() {
    let first = json!({"type": "ready", "source": "first"});
    let second = json!({"type": "ready", "source": "second"});
    let first_chunks = chunk_frames(
        "first-id",
        &serde_json::to_vec(&first).expect("serialize first"),
        5,
    )
    .expect("split first");
    let second_chunks = chunk_frames(
        "second-id",
        &serde_json::to_vec(&second).expect("serialize second"),
        5,
    )
    .expect("split second");
    assert!(first_chunks.len() > 1 && second_chunks.len() > 1);

    let max_total = first_chunks.len().max(second_chunks.len());
    let mut decoder = FrameDecoder::new(RpcLimits::default());
    for index in 0..max_total {
        if let Some(chunk) = first_chunks.get(index) {
            feed_json_frame(&mut decoder, chunk);
        }
        if let Some(chunk) = second_chunks.get(index) {
            feed_json_frame(&mut decoder, chunk);
        }
    }

    let frames = collect_frames(&mut decoder);
    assert_eq!(frames, vec![Ok(first), Ok(second)]);
}

#[test]
fn rejects_invalid_chunk_frames() {
    let cases = [
        (
            json!({"type": "rpc_chunk", "chunkId": "missing", "index": 0, "total": 1}),
            ChunkErrorReason::MissingField,
        ),
        (
            json!({"type": "rpc_chunk", "chunkId": "bad-index", "index": "0", "total": 1, "data": ""}),
            ChunkErrorReason::InvalidField,
        ),
        (
            json!({"type": "rpc_chunk", "chunkId": "bad-base64", "index": 0, "total": 1, "data": "%%%"}),
            ChunkErrorReason::InvalidBase64,
        ),
    ];
    for (frame, reason) in cases {
        let mut decoder = FrameDecoder::new(RpcLimits::default());
        feed_json_frame(&mut decoder, &frame);
        assert_eq!(
            decoder.next_frame(),
            Some(Err(FramingFailure::InvalidChunk { reason }))
        );
        assert!(decoder.next_frame().is_none());
        assert!(decoder.finish().is_none());
    }
}

#[test]
fn rejects_chunk_larger_than_limit_and_accepts_exact_limit() {
    let payload = b"abcd";
    let chunks = chunk_frames("size-id", payload, 4).expect("one chunk");
    assert_eq!(chunks.len(), 1);

    let exact_limits = RpcLimits {
        max_chunk_bytes: 4,
        ..Default::default()
    };
    let mut decoder = FrameDecoder::new(exact_limits.clone());
    feed_json_frame(&mut decoder, &chunks[0]);
    // "abcd" is not valid JSON, so the exact-size chunk passes size checks and
    // then fails JSON decoding.
    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::MalformedJson))
    );

    let small_limits = RpcLimits {
        max_chunk_bytes: 3,
        ..Default::default()
    };
    let mut decoder = FrameDecoder::new(small_limits);
    feed_json_frame(&mut decoder, &chunks[0]);
    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::InvalidChunk {
            reason: ChunkErrorReason::ChunkTooLarge,
        }))
    );
}

#[test]
fn enforces_chunk_ordering_and_total_consistency() {
    let payload = serde_json::to_vec(&json!({"type": "ready", "data": "0123456789"}))
        .expect("serialize payload");
    let chunks = chunk_frames("order-id", &payload, 5).expect("split chunks");
    assert!(chunks.len() > 2);

    let mut decoder = FrameDecoder::new(RpcLimits::default());
    feed_json_frame(&mut decoder, &chunks[1]);
    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::InvalidChunk {
            reason: ChunkErrorReason::UnexpectedIndex,
        }))
    );

    let mut decoder = FrameDecoder::new(RpcLimits::default());
    feed_json_frame(&mut decoder, &chunks[0]);
    let mut mismatched = chunks[1].clone();
    mismatched["total"] = json!(99);
    feed_json_frame(&mut decoder, &mismatched);
    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::InvalidChunk {
            reason: ChunkErrorReason::TotalMismatch,
        }))
    );

    let mut decoder = FrameDecoder::new(RpcLimits::default());
    feed_json_frame(&mut decoder, &chunks[0]);
    feed_json_frame(&mut decoder, &chunks[0]);
    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::InvalidChunk {
            reason: ChunkErrorReason::UnexpectedIndex,
        }))
    );
}

#[test]
fn enforces_reassembled_byte_cap() {
    let limits = RpcLimits {
        max_reassembled_bytes: 5,
        ..Default::default()
    };
    let payload = serde_json::to_vec(&json!({"type": "ready", "data": "abcdefgh"}))
        .expect("serialize payload");
    let chunks = chunk_frames("cap-id", &payload, 3).expect("split chunks");
    let first_len = base64_decode_len(&chunks[0]);
    let second_len = base64_decode_len(&chunks[1]);

    let mut decoder = FrameDecoder::new(limits);
    feed_json_frame(&mut decoder, &chunks[0]);
    assert!(decoder.next_frame().is_none());
    feed_json_frame(&mut decoder, &chunks[1]);

    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::ReassembledCapExceeded {
            limit_bytes: 5,
            observed_bytes: first_len + second_len,
        }))
    );
}

#[test]
fn enforces_aggregate_reassembled_byte_cap_across_chunk_ids() {
    let limits = RpcLimits {
        max_reassembled_bytes: 5,
        ..Default::default()
    };
    let first = chunk_frames("aggregate-first", b"abcdefgh", 3).expect("split first");
    let second = chunk_frames("aggregate-second", b"abcdefgh", 3).expect("split second");

    let mut decoder = FrameDecoder::new(limits);
    feed_json_frame(&mut decoder, &first[0]);
    assert!(decoder.next_frame().is_none());
    feed_json_frame(&mut decoder, &second[0]);

    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::ReassembledCapExceeded {
            limit_bytes: 5,
            observed_bytes: 6,
        }))
    );
    assert!(decoder.next_frame().is_none());
    assert!(decoder.finish().is_none());
}

#[test]
fn completed_chunk_sequence_frees_aggregate_reassembly_budget() {
    let first_frame = json!({"type": "ready", "data": "abcdefgh"});
    let second_frame = json!({"type": "ready", "data": "ijklmnop"});
    let first_bytes = serde_json::to_vec(&first_frame).expect("serialize first");
    let second_bytes = serde_json::to_vec(&second_frame).expect("serialize second");
    assert_eq!(first_bytes.len(), second_bytes.len());
    let limits = RpcLimits {
        max_reassembled_bytes: first_bytes.len(),
        ..Default::default()
    };
    let first_chunks = chunk_frames("free-first", &first_bytes, 5).expect("split first");
    let second_chunks = chunk_frames("free-second", &second_bytes, 5).expect("split second");
    assert!(first_chunks.len() > 1 && second_chunks.len() > 1);

    let mut decoder = FrameDecoder::new(limits);
    for chunk in &first_chunks[..first_chunks.len() - 1] {
        feed_json_frame(&mut decoder, chunk);
        assert!(decoder.next_frame().is_none());
    }
    feed_json_frame(&mut decoder, &first_chunks[first_chunks.len() - 1]);
    assert_eq!(decoder.next_frame(), Some(Ok(first_frame)));

    for chunk in &second_chunks[..second_chunks.len() - 1] {
        feed_json_frame(&mut decoder, chunk);
        assert!(decoder.next_frame().is_none());
    }
    feed_json_frame(&mut decoder, &second_chunks[second_chunks.len() - 1]);
    assert_eq!(decoder.next_frame(), Some(Ok(second_frame)));
    assert!(decoder.next_frame().is_none());
    assert!(decoder.finish().is_none());
}

#[test]
fn rejects_new_chunk_sequence_at_max_in_flight_limit() {
    let limits = RpcLimits {
        max_in_flight_reassemblies: 1,
        ..Default::default()
    };
    let first = chunk_frames("in-flight-first", b"abcdefgh", 3).expect("split first");
    let second = chunk_frames("in-flight-second", b"abcdefgh", 3).expect("split second");
    assert!(first.len() > 1 && second.len() > 1);

    let mut decoder = FrameDecoder::new(limits);
    feed_json_frame(&mut decoder, &first[0]);
    assert!(decoder.next_frame().is_none());
    feed_json_frame(&mut decoder, &second[0]);

    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::InvalidChunk {
            reason: ChunkErrorReason::TooManyReassemblies,
        }))
    );
    assert!(decoder.next_frame().is_none());
    assert!(decoder.finish().is_none());
}

#[test]
fn completed_chunk_sequence_frees_in_flight_slot() {
    let limits = RpcLimits {
        max_in_flight_reassemblies: 1,
        ..Default::default()
    };
    let frame = json!({"type": "ready", "data": "abcdefgh"});
    let payload = serde_json::to_vec(&frame).expect("serialize payload");
    let first_chunks = chunk_frames("slot-first", &payload, 5).expect("split first");
    let second_chunks = chunk_frames("slot-second", &payload, 5).expect("split second");
    assert!(first_chunks.len() > 1 && second_chunks.len() > 1);

    let mut decoder = FrameDecoder::new(limits);
    for chunk in &first_chunks[..first_chunks.len() - 1] {
        feed_json_frame(&mut decoder, chunk);
        assert!(decoder.next_frame().is_none());
    }
    feed_json_frame(&mut decoder, &first_chunks[first_chunks.len() - 1]);
    assert_eq!(decoder.next_frame(), Some(Ok(frame.clone())));

    for chunk in &second_chunks[..second_chunks.len() - 1] {
        feed_json_frame(&mut decoder, chunk);
        assert!(decoder.next_frame().is_none());
    }
    feed_json_frame(&mut decoder, &second_chunks[second_chunks.len() - 1]);
    assert_eq!(decoder.next_frame(), Some(Ok(frame)));
    assert!(decoder.next_frame().is_none());
    assert!(decoder.finish().is_none());
}

fn base64_decode_len(chunk: &Value) -> usize {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    let data = chunk["data"].as_str().expect("chunk data string");
    STANDARD.decode(data).expect("valid base64").len()
}

#[test]
fn rejects_nested_chunks_and_reassembled_frame_errors() {
    let nested = json!({
        "type": "rpc_chunk",
        "chunkId": "inner",
        "index": 0,
        "total": 1,
        "data": ""
    });
    let nested_chunks = chunk_frames(
        "outer",
        &serde_json::to_vec(&nested).expect("serialize nested"),
        128,
    )
    .expect("encode nested");
    let mut decoder = FrameDecoder::new(RpcLimits::default());
    feed_json_frame(&mut decoder, &nested_chunks[0]);
    assert_eq!(
        decoder.next_frame(),
        Some(Err(FramingFailure::InvalidChunk {
            reason: ChunkErrorReason::NestedChunk,
        }))
    );

    let frame_error = json!({"type": "rpc_frame_error"});
    let error_chunks = chunk_frames(
        "error",
        &serde_json::to_vec(&frame_error).expect("serialize error"),
        128,
    )
    .expect("encode error");
    let mut decoder = FrameDecoder::new(RpcLimits::default());
    feed_json_frame(&mut decoder, &error_chunks[0]);
    assert_eq!(decoder.next_frame(), Some(Err(FramingFailure::FrameError)));
}

#[test]
fn rejects_invalid_reassembled_payloads() {
    let cases = [
        (b"not json".as_slice(), FramingFailure::MalformedJson),
        (b"[]".as_slice(), FramingFailure::MalformedFrame),
        (b"{\"type\":7}".as_slice(), FramingFailure::MalformedFrame),
    ];
    for (payload, expected) in cases {
        let chunks = chunk_frames("payload-id", payload, 128).expect("encode payload");
        let mut decoder = FrameDecoder::new(RpcLimits::default());
        feed_json_frame(&mut decoder, &chunks[0]);
        assert_eq!(decoder.next_frame(), Some(Err(expected)));
        assert!(decoder.next_frame().is_none());
    }
}

#[test]
fn finish_reports_incomplete_chunk_sequences() {
    let payload = serde_json::to_vec(&json!({"type": "ready", "data": "0123456789"}))
        .expect("serialize payload");
    let chunks = chunk_frames("incomplete-id", &payload, 5).expect("split chunks");
    assert!(chunks.len() > 1);

    let mut decoder = FrameDecoder::new(RpcLimits::default());
    feed_json_frame(&mut decoder, &chunks[0]);
    assert!(decoder.next_frame().is_none());

    assert_eq!(
        decoder.finish(),
        Some(Err(FramingFailure::InvalidChunk {
            reason: ChunkErrorReason::Incomplete,
        }))
    );
    assert!(decoder.finish().is_none());
    assert!(decoder.next_frame().is_none());
}

#[test]
fn command_kind_and_failures_display_without_payload_bytes() {
    assert_eq!(
        CommandKind::from_command_type("negotiate_protocol"),
        CommandKind::NegotiateProtocol
    );
    assert_eq!(
        CommandKind::from_command_type("get_state").command_type(),
        "get_state"
    );
    assert_eq!(
        CommandKind::from_command_type("set_host_tools"),
        CommandKind::SetHostTools
    );
    assert_eq!(CommandKind::from_command_type("abort"), CommandKind::Abort);
    let other = CommandKind::from_command_type("custom");
    assert_eq!(other.command_type(), "custom");

    let failures: Vec<RpcFailure> = vec![
        RpcFailure::Framing(FramingFailure::InvalidChunk {
            reason: ChunkErrorReason::InvalidBase64,
        }),
        RpcFailure::QueueOverflow {
            direction: QueueDirection::Inbound,
        },
        RpcFailure::CommandTimeout {
            command: CommandKind::GetState,
            timeout: Duration::from_millis(5),
        },
        RpcFailure::ProcessExited { code: Some(3) },
        RpcFailure::ProcessExited { code: None },
        RpcFailure::Io {
            kind: std::io::ErrorKind::BrokenPipe,
        },
        RpcFailure::Disposed,
    ];
    for failure in failures {
        let message = failure.to_string();
        assert!(!message.is_empty());
        assert!(!message.contains("secret-payload-bytes"));
        let _: &dyn std::error::Error = &failure;
    }
}
