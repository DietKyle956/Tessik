//! Scripted OMP RPC v2 scenario coverage through `tessik-omp-standin`.
//!
//! These scenarios drive the stand-in over real pipes through
//! [`RpcConnection`] and never spawn OMP. They cover every persisted and
//! live-only `SessionEvent` input path, truncation-sizing boundaries,
//! chunked reassembly, and typed framing/lifecycle failures.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tessik_agent::rpc::connection::RpcConnection;
use tessik_agent::rpc::error::{ChunkErrorReason, CommandKind, FramingFailure, RpcFailure};
use tessik_agent::rpc::limits::{MAX_FRAME_BYTES, RpcLimits};
use tessik_agent::rpc::protocol::is_known_inbound_event_frame;

mod common;

use common::{TIMEOUT, recv_one, scenario_connection};

fn emit_steps(frames: &[Value]) -> Vec<Value> {
    frames
        .iter()
        .map(|frame| json!({"op": "emit", "frame": frame}))
        .collect()
}

fn assert_known_raw_frames(frames: &[Value]) {
    for frame in frames {
        let frame_type = frame["type"].as_str().expect("frame type string");
        assert!(
            is_known_inbound_event_frame(frame_type),
            "scenario frame type {frame_type} must be known to the adapter"
        );
    }
}

fn expect_frames(connection: &RpcConnection, expected: &[Value]) {
    for (index, expected_frame) in expected.iter().enumerate() {
        let received = recv_one(connection);
        assert_eq!(&received, expected_frame, "frame {index} mismatch");
    }
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Ok(None),
        "unexpected extra frame after {} frames",
        expected.len()
    );
}

// ---------------------------------------------------------------------------
// 1. All persisted SessionEvent paths
// ---------------------------------------------------------------------------

#[test]
fn persisted_session_event_raw_inputs_are_emitted_in_exact_order() {
    let user_message = json!({
        "type": "message_end",
        "messageId": "msg-user-1",
        "message": {
            "role": "user",
            "content": [{"type": "text", "text": "Summarize the current task status."}],
            "steering": false,
            "timestamp": 1_766_000_000_000u64,
        },
    });
    let assistant_with_cost = json!({
        "type": "message_end",
        "messageId": "msg-assistant-1",
        "message": {
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "First check the fixture bytes."},
                {"type": "text", "text": "I reviewed the failing test."},
            ],
            "api": "openai-completions",
            "provider": "deepseek",
            "model": "deepseek-v4-flash",
            "usage": {
                "input": 1200,
                "output": 340,
                "cacheRead": 100,
                "cacheWrite": 50,
                "totalTokens": 1690,
                "reasoningTokens": 80,
                "contextTokens": 2048,
                "cost": {
                    "input": 0.0012,
                    "output": 0.0034,
                    "cacheRead": 0.0001,
                    "cacheWrite": 0.0002,
                    "total": 0.0049,
                },
            },
            "stopReason": "stop",
            "timestamp": 1_766_000_000_001u64,
        },
    });
    let assistant_without_cost = json!({
        "type": "message_end",
        "messageId": "msg-assistant-2",
        "message": {
            "role": "assistant",
            "content": [{"type": "text", "text": "The contract round-trips."}],
            "api": "openai-completions",
            "provider": "deepseek",
            "model": "deepseek-v4-flash",
            "usage": {
                "input": 100,
                "output": 25,
                "cacheRead": 0,
                "cacheWrite": 0,
                "totalTokens": 125,
            },
            "stopReason": "stop",
            "timestamp": 1_766_000_000_002u64,
        },
    });
    let assistant_without_usage = json!({
        "type": "message_end",
        "messageId": "msg-assistant-3",
        "message": {
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "Drafting the response."},
                {"type": "text", "text": "Done."},
            ],
            "api": "openai-completions",
            "provider": "deepseek",
            "model": "deepseek-v4-flash",
            "stopReason": "stop",
            "timestamp": 1_766_000_000_003u64,
        },
    });
    let tool_started = json!({
        "type": "tool_execution_start",
        "toolCallId": "tool-call-1",
        "toolName": "read",
        "args": {"path": "crates/tessik-contract/src/lib.rs"},
    });
    let tool_finished = json!({
        "type": "tool_execution_end",
        "toolCallId": "tool-call-1",
        "toolName": "read",
        "result": {
            "content": [{"type": "text", "text": "{\"bytes\":42,\"path\":\"README.md\"}"}],
        },
        "isError": false,
    });
    let turn_failed = json!({
        "type": "prompt_result",
        "id": "prompt-1",
        "agentInvoked": true,
        "status": "error",
        "error": {
            "stopReason": "error",
            "errorStatus": 429,
            "errorId": 64,
            "retryable": true,
            "errorMessage": "provider rejected request for key [redacted]",
        },
        "sessionSettled": true,
    });
    let compaction_start = json!({
        "type": "auto_compaction_start",
        "reason": "threshold",
        "action": "snapcompact",
    });
    let compaction_end = json!({
        "type": "auto_compaction_end",
        "action": "snapcompact",
        "result": {
            "summary": "Compacted context.",
            "firstKeptEntryId": "entry-1",
            "tokensBefore": 240_000,
            "tokensAfter": 96_000,
        },
        "aborted": false,
        "willRetry": false,
    });
    let model_changed = json!({
        "type": "model_changed",
        "provider": "deepseek",
        "modelId": "deepseek-v4-flash",
    });
    let notice = json!({
        "type": "notice",
        "level": "warning",
        "message": "Context compaction is approaching.",
    });

    let frames = vec![
        user_message,
        assistant_with_cost,
        assistant_without_cost,
        assistant_without_usage,
        tool_started,
        tool_finished,
        turn_failed,
        compaction_start,
        compaction_end,
        model_changed,
        notice,
    ];
    assert_known_raw_frames(&frames);

    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
        "steps": emit_steps(&frames),
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    expect_frames(&connection, &frames);
    connection.dispose();
    assert!(connection.is_disposed());
}

// ---------------------------------------------------------------------------
// 2. All live-only SessionEvent paths and session snapshot inputs
// ---------------------------------------------------------------------------

#[test]
fn live_only_session_event_raw_inputs_are_emitted_in_exact_order() {
    let assistant_message = json!({
        "role": "assistant",
        "content": [{"type": "text", "text": "Done."}],
        "api": "openai-completions",
        "provider": "deepseek",
        "model": "deepseek-v4-flash",
        "usage": {
            "input": 10,
            "output": 5,
            "cacheRead": 0,
            "cacheWrite": 0,
            "totalTokens": 15,
        },
        "stopReason": "stop",
        "timestamp": 1_766_000_000_204u64,
    });
    let frames = vec![
        json!({"type": "agent_start"}),
        json!({"type": "turn_start"}),
        json!({
            "type": "message_start",
            "messageId": "msg-live-1",
            "message": {
                "role": "assistant",
                "content": [],
                "api": "openai-completions",
                "provider": "deepseek",
                "model": "deepseek-v4-flash",
                "timestamp": 1_766_000_000_100u64,
            },
        }),
        json!({
            "type": "message_update",
            "messageId": "msg-live-1",
            "message": {
                "role": "assistant",
                "content": [{"type": "thinking", "thinking": "Check the contract "}],
                "provider": "deepseek",
                "model": "deepseek-v4-flash",
            },
            "assistantMessageEvent": {
                "type": "thinking_delta",
                "contentIndex": 0,
                "delta": "Check the contract ",
            },
        }),
        json!({
            "type": "message_update",
            "messageId": "msg-live-1",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "The test "}],
                "provider": "deepseek",
                "model": "deepseek-v4-flash",
            },
            "assistantMessageEvent": {
                "type": "text_delta",
                "contentIndex": 1,
                "delta": "The test ",
            },
        }),
        json!({
            "type": "queue_update",
            "steering": ["focus on tests"],
            "followUp": ["then summarize", "and stop"],
            "liveSteered": 1,
        }),
        json!({
            "type": "host_tool_update",
            "id": "call-live-1",
            "toolCallId": "tool-call-live-1",
            "content": [{"type": "text", "text": "partial host tool output"}],
        }),
        json!({
            "type": "host_tool_cancel",
            "id": "call-live-1",
            "toolCallId": "tool-call-live-1",
        }),
        json!({
            "type": "auto_compaction_start",
            "reason": "overflow",
            "action": "context-full",
        }),
        json!({
            "type": "auto_compaction_end",
            "action": "context-full",
            "result": {
                "summary": "Compacted context.",
                "firstKeptEntryId": "entry-2",
                "tokensBefore": 200_000,
                "tokensAfter": 80_000,
            },
            "aborted": false,
            "willRetry": false,
        }),
        json!({
            "type": "turn_end",
            "message": assistant_message,
            "toolResults": [],
        }),
        json!({
            "type": "agent_end",
            "messages": [],
            "isTerminal": true,
            "yielded": true,
        }),
        json!({"type": "session_settled"}),
    ];
    assert_known_raw_frames(&frames);

    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
        "steps": emit_steps(&frames),
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    expect_frames(&connection, &frames);
    connection.dispose();
    assert!(connection.is_disposed());
}

#[test]
fn mid_turn_active_sequence_reaches_snapshot_inputs_in_order() {
    let frames = vec![
        json!({"type": "turn_start"}),
        json!({
            "type": "message_start",
            "messageId": "msg-active-1",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "Working on the task."}],
                "api": "openai-completions",
                "provider": "deepseek",
                "model": "deepseek-v4-flash",
                "timestamp": 1_766_000_000_300u64,
            },
        }),
        json!({
            "type": "tool_execution_start",
            "toolCallId": "tool-call-active-1",
            "toolName": "bash",
            "args": {"command": "cargo test"},
        }),
    ];
    assert_known_raw_frames(&frames);

    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
        "steps": emit_steps(&frames),
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    expect_frames(&connection, &frames);
    connection.dispose();
    assert!(connection.is_disposed());
}

// ---------------------------------------------------------------------------
// 3. Truncation-sizing boundaries and chunked reassembly
// ---------------------------------------------------------------------------

fn tool_args_of_len(target_len: usize) -> Value {
    let base = json!({"path": ""});
    let base_len = serde_json::to_vec(&base)
        .expect("serialize base args")
        .len();
    let args = json!({"path": "a".repeat(target_len - base_len)});
    assert_eq!(
        serde_json::to_vec(&args).expect("serialize args").len(),
        target_len
    );
    args
}

fn tool_result_of_len(target_len: usize) -> Value {
    let base = json!({"content": [{"type": "text", "text": ""}]});
    let base_len = serde_json::to_vec(&base)
        .expect("serialize base result")
        .len();
    let result = json!({
        "content": [{"type": "text", "text": "r".repeat(target_len - base_len)}],
    });
    assert_eq!(
        serde_json::to_vec(&result).expect("serialize result").len(),
        target_len
    );
    result
}

fn prompt_failure_frame(id: &str, error_message_len: usize) -> Value {
    json!({
        "type": "prompt_result",
        "id": id,
        "agentInvoked": true,
        "status": "error",
        "error": {
            "stopReason": "error",
            "errorStatus": 400,
            "errorId": 64,
            "retryable": false,
            "errorMessage": "e".repeat(error_message_len),
        },
        "sessionSettled": true,
    })
}

fn notice_frame_of_json_len(target_len: usize) -> Value {
    let base = json!({"type": "notice", "level": "info", "message": ""});
    let base_len = serde_json::to_vec(&base)
        .expect("serialize base notice")
        .len();
    let frame = json!({
        "type": "notice",
        "level": "info",
        "message": "n".repeat(target_len - base_len),
    });
    assert_eq!(
        serde_json::to_vec(&frame).expect("serialize notice").len(),
        target_len
    );
    frame
}

#[test]
fn truncation_sizing_and_chunked_reassembly_preserve_frames_intact() {
    const SMALL_CHUNK_SIZE: usize = 4096;
    const LARGE_UNCHUNKED_LEN: usize = 1_000_000;

    let chunked_frames = vec![
        json!({
            "type": "tool_execution_start",
            "toolCallId": "tool-args-262144",
            "toolName": "edit",
            "args": tool_args_of_len(262_144),
        }),
        json!({
            "type": "tool_execution_start",
            "toolCallId": "tool-args-262145",
            "toolName": "edit",
            "args": tool_args_of_len(262_145),
        }),
        json!({
            "type": "tool_execution_end",
            "toolCallId": "tool-result-262144",
            "toolName": "read",
            "result": tool_result_of_len(262_144),
            "isError": false,
        }),
        json!({
            "type": "tool_execution_end",
            "toolCallId": "tool-result-262145",
            "toolName": "read",
            "result": tool_result_of_len(262_145),
            "isError": false,
        }),
        prompt_failure_frame("prompt-error-4096", 4_096),
        prompt_failure_frame("prompt-error-4097", 4_097),
    ];
    for (index, frame) in chunked_frames.iter().enumerate() {
        assert!(
            serde_json::to_vec(frame).expect("serialize frame").len() > SMALL_CHUNK_SIZE,
            "chunked frame {index} must span multiple chunks"
        );
    }

    let large_unchunked = notice_frame_of_json_len(LARGE_UNCHUNKED_LEN);
    assert!(
        serde_json::to_vec(&large_unchunked)
            .expect("serialize large frame")
            .len()
            < MAX_FRAME_BYTES
    );
    let mut expected = chunked_frames.clone();
    expected.push(large_unchunked.clone());
    assert_known_raw_frames(&expected);

    let mut steps = Vec::new();
    for (index, frame) in chunked_frames.iter().enumerate() {
        steps.push(json!({
            "op": "emitChunks",
            "chunkId": format!("sized-chunk-{index}"),
            "frame": frame,
            "chunkSize": SMALL_CHUNK_SIZE,
        }));
    }
    steps.push(json!({"op": "emit", "frame": large_unchunked}));
    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
        "steps": steps,
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    let mut received_frames = Vec::new();
    for (index, expected_frame) in expected.iter().enumerate() {
        let received = recv_one(&connection);
        assert_eq!(&received, expected_frame, "frame {index} mismatch");
        assert_eq!(
            serde_json::to_vec(&received).expect("serialize received"),
            serde_json::to_vec(expected_frame).expect("serialize expected"),
            "frame {index} bytes changed during chunked transport"
        );
        received_frames.push(received);
    }

    assert_eq!(
        serde_json::to_vec(&received_frames[0]["args"])
            .expect("serialize received args 262144")
            .len(),
        262_144
    );
    assert_eq!(
        serde_json::to_vec(&received_frames[1]["args"])
            .expect("serialize received args 262145")
            .len(),
        262_145
    );
    assert_eq!(
        serde_json::to_vec(&received_frames[2]["result"])
            .expect("serialize received result 262144")
            .len(),
        262_144
    );
    assert_eq!(
        serde_json::to_vec(&received_frames[3]["result"])
            .expect("serialize received result 262145")
            .len(),
        262_145
    );
    assert_eq!(
        received_frames[4]["error"]["errorMessage"]
            .as_str()
            .expect("error message string")
            .len(),
        4_096
    );
    assert_eq!(
        received_frames[5]["error"]["errorMessage"]
            .as_str()
            .expect("error message string")
            .len(),
        4_097
    );
    assert_eq!(
        serde_json::to_vec(&received_frames[6])
            .expect("serialize received large frame")
            .len(),
        LARGE_UNCHUNKED_LEN
    );
    assert!(
        serde_json::to_vec(&received_frames[6])
            .expect("serialize received large frame")
            .len()
            < MAX_FRAME_BYTES
    );
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Ok(None),
        "chunked transport produced an extra partial frame"
    );

    connection.dispose();
    assert!(connection.is_disposed());
}

// ---------------------------------------------------------------------------
// 4. Failure, oversize, reassembly, and unknown additive cases
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum ExpectedFailure {
    Framing(FramingFailure),
    OversizeFrame {
        limit_bytes: usize,
        observed_bytes: usize,
    },
    ProcessExited {
        code: Option<i32>,
    },
    CommandTimeout {
        command: CommandKind,
        timeout: Duration,
    },
}

enum FailureTrigger {
    Recv,
    Abort,
}

fn assert_expected_failure(name: &str, expected: &ExpectedFailure, actual: &RpcFailure) {
    match (expected, actual) {
        (ExpectedFailure::Framing(expected), RpcFailure::Framing(actual)) => {
            assert_eq!(actual, expected, "case {name}");
        }
        (
            ExpectedFailure::OversizeFrame {
                limit_bytes,
                observed_bytes,
            },
            RpcFailure::Framing(FramingFailure::OversizeFrame {
                limit_bytes: actual_limit,
                observed_bytes: actual_observed,
            }),
        ) => {
            assert_eq!(actual_limit, limit_bytes, "case {name}");
            assert_eq!(actual_observed, observed_bytes, "case {name}");
        }
        (
            ExpectedFailure::ProcessExited {
                code: expected_code,
            },
            RpcFailure::ProcessExited { code: actual_code },
        ) => {
            assert_eq!(actual_code, expected_code, "case {name}");
        }
        (
            ExpectedFailure::CommandTimeout { command, timeout },
            RpcFailure::CommandTimeout {
                command: actual_command,
                timeout: actual_timeout,
            },
        ) => {
            assert_eq!(actual_command, command, "case {name}");
            assert_eq!(actual_timeout, timeout, "case {name}");
        }
        (expected, actual) => panic!("case {name}: expected {expected:?}, got {actual:?}"),
    }
}

#[test]
fn failure_oversize_and_reassembly_cases_are_typed_and_dispose_child() {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    let reassembly_frame = json!({"type": "message_end", "data": "x".repeat(64)});
    let aggregate_chunk_data = STANDARD.encode([b'a'; 20]);
    let aggregate_first_line = json!({
        "type": "rpc_chunk",
        "chunkId": "aggregate-1",
        "index": 0,
        "total": 2,
        "data": aggregate_chunk_data.clone(),
    })
    .to_string();
    let aggregate_second_line = json!({
        "type": "rpc_chunk",
        "chunkId": "aggregate-2",
        "index": 0,
        "total": 2,
        "data": aggregate_chunk_data,
    })
    .to_string();
    let cap_limits = RpcLimits {
        max_reassembled_bytes: 32,
        ..Default::default()
    };
    let delay_limits = RpcLimits {
        abort_command_timeout: Duration::from_millis(30),
        ..Default::default()
    };

    let cases = vec![
        (
            "malformed_json",
            json!({
                "emitReady": false,
                "readStdin": false,
                "steps": [{"op": "emitLine", "line": "{not valid json"}],
            }),
            RpcLimits::default(),
            FailureTrigger::Recv,
            ExpectedFailure::Framing(FramingFailure::MalformedJson),
        ),
        (
            "oversize_default_1mib",
            json!({
                "emitReady": false,
                "readStdin": false,
                "steps": [{"op": "emitOversize", "bytes": MAX_FRAME_BYTES + 1}],
            }),
            RpcLimits::default(),
            FailureTrigger::Recv,
            ExpectedFailure::OversizeFrame {
                limit_bytes: MAX_FRAME_BYTES,
                observed_bytes: MAX_FRAME_BYTES + 1,
            },
        ),
        (
            "invalid_chunk_sequence",
            json!({
                "emitReady": false,
                "readStdin": false,
                "steps": [{
                    "op": "emitLine",
                    "line": "{\"type\":\"rpc_chunk\",\"chunkId\":\"bad-seq\",\"index\":1,\"total\":2,\"data\":\"AA==\"}",
                }],
            }),
            RpcLimits::default(),
            FailureTrigger::Recv,
            ExpectedFailure::Framing(FramingFailure::InvalidChunk {
                reason: ChunkErrorReason::UnexpectedIndex,
            }),
        ),
        (
            "reassembled_cap_exceeded",
            json!({
                "emitReady": false,
                "readStdin": false,
                "steps": [{
                    "op": "emitChunks",
                    "chunkId": "cap-1",
                    "frame": reassembly_frame,
                    "chunkSize": 16,
                }],
            }),
            cap_limits.clone(),
            FailureTrigger::Recv,
            ExpectedFailure::Framing(FramingFailure::ReassembledCapExceeded {
                limit_bytes: 32,
                observed_bytes: 48,
            }),
        ),
        (
            "aggregate_reassembled_cap_exceeded",
            json!({
                "emitReady": false,
                "readStdin": false,
                "steps": [
                    {"op": "emitLine", "line": aggregate_first_line},
                    {"op": "emitLine", "line": aggregate_second_line},
                ],
            }),
            cap_limits,
            FailureTrigger::Recv,
            ExpectedFailure::Framing(FramingFailure::ReassembledCapExceeded {
                limit_bytes: 32,
                observed_bytes: 40,
            }),
        ),
        (
            "rpc_frame_error",
            json!({
                "emitReady": false,
                "readStdin": false,
                "steps": [{
                    "op": "emitLine",
                    "line": "{\"type\":\"rpc_frame_error\",\"code\":\"bad\"}",
                }],
            }),
            RpcLimits::default(),
            FailureTrigger::Recv,
            ExpectedFailure::Framing(FramingFailure::FrameError),
        ),
        (
            "crash",
            json!({
                "emitReady": false,
                "readStdin": false,
                "steps": [{"op": "crash", "code": 9}],
            }),
            RpcLimits::default(),
            FailureTrigger::Recv,
            ExpectedFailure::ProcessExited { code: Some(9) },
        ),
        (
            "control_delay_timeout",
            json!({
                "emitReady": false,
                "readStdin": true,
                "abort": {"delayMs": 300},
            }),
            delay_limits,
            FailureTrigger::Abort,
            ExpectedFailure::CommandTimeout {
                command: CommandKind::Abort,
                timeout: Duration::from_millis(30),
            },
        ),
    ];

    for (name, scenario, limits, trigger, expected) in cases {
        let (connection, _dir) = scenario_connection(&scenario, limits);

        match trigger {
            FailureTrigger::Recv => {
                let failure = match connection.recv_frame_timeout(TIMEOUT) {
                    Err(failure) => failure,
                    Ok(Some(frame)) => {
                        panic!("case {name}: expected failure, received event {frame}")
                    }
                    Ok(None) => panic!("case {name}: expected failure, but no frame arrived"),
                };
                assert_expected_failure(name, &expected, &failure);
                assert_eq!(
                    connection.recv_frame_timeout(Duration::from_millis(100)),
                    Err(failure),
                    "case {name}: expected no partial event after failure"
                );
            }
            FailureTrigger::Abort => {
                let failure = connection.abort().expect_err("abort should time out");
                assert_expected_failure(name, &expected, &failure);
                assert_eq!(
                    connection.recv_frame_timeout(Duration::from_millis(100)),
                    Ok(None),
                    "case {name}: control timeout must not deliver an event"
                );
                connection.dispose();
            }
        }

        let started = Instant::now();
        assert!(
            connection.wait_for_exit(Duration::from_secs(2)).is_some(),
            "case {name}: child was not disposed"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "case {name}: child disposal took too long"
        );
        assert!(
            connection.is_disposed(),
            "case {name}: connection not disposed"
        );
    }
}

#[test]
fn unknown_additive_frame_is_skipped_then_known_frame_is_delivered() {
    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
        "steps": [
            {
                "op": "emit",
                "frame": {
                    "type": "future_additive_event",
                    "payload": {"secret": "hidden"},
                },
            },
            {
                "op": "emit",
                "frame": {"type": "notice", "level": "info", "message": "after-unknown"},
            },
        ],
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    expect_frames(
        &connection,
        &[json!({"type": "notice", "level": "info", "message": "after-unknown"})],
    );
    connection.dispose();
    assert!(connection.is_disposed());
}
