use std::fs;
use std::io::{self, Read, Write};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tessik_agent::rpc::connection::{RpcChildHandle, RpcConnection};
use tessik_agent::rpc::error::{
    ChunkErrorReason, CommandKind, FramingFailure, QueueDirection, RpcFailure,
};
use tessik_agent::rpc::limits::{
    DISPOSE_GRACEFUL_WAIT, DISPOSE_KILL_WAIT, HUB_SHUTDOWN_WINDOW, MAX_FRAME_BYTES, RpcLimits,
    STDERR_LINE_MAX_BYTES, WRITER_DRAIN_TIMEOUT,
};
use tessik_agent::rpc::{DisposeOptions, DisposeOutcome, DisposeTiming};
use tessik_core::redaction::Redactor;
use tessik_core::secret::Secret;

mod common;

use common::{
    captured_log, install_trace_capture, recv_one, scenario_connection,
    wait_for_captured_log_contains,
};

#[test]
fn control_handshake_commands_and_host_tool_flow() {
    let scenario = json!({
        "onCommand": {
            "prompt": [{
                "op": "emitHostToolCall",
                "id": "call-1",
                "toolCallId": "tool-call-1",
                "toolName": "read_file",
                "arguments": {"path": "README.md"},
            }],
            "host_tool_result": [{
                "op": "emit",
                "frame": {"type": "message_update", "data": {"text": "tool result received"}},
            }],
        },
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    let ready = recv_one(&connection);
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["protocolVersion"], 1);
    assert_eq!(ready["supportedProtocolVersions"], json!([1, 2]));
    assert_eq!(ready["maxFrameBytes"], 1_048_576);
    assert_eq!(ready["maxReassembledFrameBytes"], 67_108_864);

    let negotiate = connection.negotiate_protocol().expect("negotiate");
    assert_eq!(negotiate["type"], "negotiate_protocol_result");
    assert_eq!(negotiate["id"], 1);
    assert_eq!(negotiate["success"], true);
    assert_eq!(negotiate["protocolVersion"], 2);

    let state = connection.get_state().expect("get_state");
    assert_eq!(state["type"], "get_state_result");
    assert_eq!(state["id"], 2);
    assert_eq!(state["success"], true);

    let tools = connection
        .set_host_tools(vec![
            json!({"name": "read_file"}),
            json!({"name": "search"}),
        ])
        .expect("set_host_tools");
    assert_eq!(tools["type"], "set_host_tools_result");
    assert_eq!(tools["id"], 3);
    assert_eq!(tools["success"], true);
    assert_eq!(tools["toolNames"], json!(["read_file", "search"]));

    let abort = connection.abort().expect("abort");
    assert_eq!(abort["type"], "abort_result");
    assert_eq!(abort["id"], 4);
    assert_eq!(abort["success"], true);

    let prompt_id = connection
        .send_command("prompt", json!({"prompt": "read the readme"}))
        .expect("send prompt");
    assert_eq!(prompt_id, 5);

    let host_tool_call = recv_one(&connection);
    assert_eq!(
        host_tool_call,
        json!({
            "type": "host_tool_call",
            "id": "call-1",
            "toolCallId": "tool-call-1",
            "toolName": "read_file",
            "arguments": {"path": "README.md"},
        })
    );

    connection
        .send_frame(json!({
            "type": "host_tool_result",
            "id": "call-1",
            "toolCallId": "tool-call-1",
            "content": [{"type": "text", "text": "hello"}],
        }))
        .expect("send host_tool_result");

    let follow_up = recv_one(&connection);
    assert_eq!(
        follow_up,
        json!({"type": "message_update", "data": {"text": "tool result received"}})
    );

    connection.dispose();
    assert!(connection.is_disposed());
}

#[test]
fn unknown_additive_frame_is_skipped_and_logged_without_payload() {
    install_trace_capture();
    let sentinel = "SENTINEL_UNKNOWN_FRAME_PAYLOAD_9f3c";
    let scenario = json!({
        "readStdin": false,
        "steps": [
            {
                "op": "emit",
                "frame": {
                    "type": "future_additive_event",
                    "payload": {"secret": sentinel},
                },
            },
            {
                "op": "emit",
                "frame": {"type": "notice", "message": "after-unknown"},
            },
        ],
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    assert_eq!(recv_one(&connection)["type"], "ready");
    assert_eq!(
        recv_one(&connection),
        json!({"type": "notice", "message": "after-unknown"})
    );
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Ok(None)
    );

    let captured = captured_log().lock().expect("captured log lock").clone();
    assert!(
        captured.contains("future_additive_event"),
        "expected frame type metadata in trace capture: {captured}"
    );
    assert!(
        !captured.contains(sentinel),
        "trace capture leaked unknown frame payload: {captured}"
    );
}

#[test]
fn control_command_timeouts_are_typed_and_bounded() {
    let control_timeout = Duration::from_millis(40);
    let abort_timeout = Duration::from_millis(25);
    let limits = RpcLimits {
        control_command_timeout: control_timeout,
        abort_command_timeout: abort_timeout,
        ..Default::default()
    };
    let scenario = json!({
        "negotiate": {"delayMs": 300},
        "getState": {"delayMs": 300},
        "setHostTools": {"delayMs": 300},
        "abort": {"delayMs": 300},
    });
    let (connection, _dir) = scenario_connection(&scenario, limits);
    assert_eq!(recv_one(&connection)["type"], "ready");

    let started = Instant::now();
    assert_eq!(
        connection.negotiate_protocol(),
        Err(RpcFailure::CommandTimeout {
            command: CommandKind::NegotiateProtocol,
            timeout: control_timeout,
        })
    );
    assert!(started.elapsed() < Duration::from_secs(1));

    let started = Instant::now();
    assert_eq!(
        connection.get_state(),
        Err(RpcFailure::CommandTimeout {
            command: CommandKind::GetState,
            timeout: control_timeout,
        })
    );
    assert!(started.elapsed() < Duration::from_secs(1));

    let started = Instant::now();
    assert_eq!(
        connection.set_host_tools(vec![]),
        Err(RpcFailure::CommandTimeout {
            command: CommandKind::SetHostTools,
            timeout: control_timeout,
        })
    );
    assert!(started.elapsed() < Duration::from_secs(1));

    let started = Instant::now();
    assert_eq!(
        connection.abort(),
        Err(RpcFailure::CommandTimeout {
            command: CommandKind::Abort,
            timeout: abort_timeout,
        })
    );
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn known_event_frame_with_numeric_id_is_queued_not_correlated_to_control_request() {
    let control_timeout = Duration::from_millis(40);
    let limits = RpcLimits {
        control_command_timeout: control_timeout,
        ..Default::default()
    };
    let event = json!({
        "type": "session_settled",
        "id": 1,
        "sessionId": "session-1",
    });
    let scenario = json!({
        "getState": {"reply": "ignore"},
        "onCommand": {
            "get_state": [{"op": "emit", "frame": event.clone()}],
        },
    });
    let (connection, _dir) = scenario_connection(&scenario, limits);
    assert_eq!(recv_one(&connection)["type"], "ready");

    assert_eq!(
        connection.get_state(),
        Err(RpcFailure::CommandTimeout {
            command: CommandKind::GetState,
            timeout: control_timeout,
        })
    );
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_secs(2)),
        Ok(Some(event))
    );

    let abort = connection.abort().expect("abort correlation still works");
    assert_eq!(abort["type"], "abort_result");
    assert_eq!(abort["id"], 2);
    assert_eq!(abort["success"], true);

    connection.dispose();
}

#[test]
fn late_response_after_timeout_is_ignored_by_request() {
    let limits = RpcLimits {
        control_command_timeout: Duration::from_millis(30),
        abort_command_timeout: Duration::from_secs(2),
        ..Default::default()
    };
    let scenario = json!({
        "negotiate": {"delayMs": 150},
    });
    let (connection, _dir) = scenario_connection(&scenario, limits);
    assert_eq!(recv_one(&connection)["type"], "ready");

    assert_eq!(
        connection.negotiate_protocol(),
        Err(RpcFailure::CommandTimeout {
            command: CommandKind::NegotiateProtocol,
            timeout: Duration::from_millis(30),
        })
    );

    let abort = connection.abort().expect("abort after late negotiate");
    assert_eq!(abort["type"], "abort_result");
    assert_eq!(abort["id"], 2);
    assert_eq!(abort["success"], true);
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Ok(None)
    );
}

#[derive(Clone)]
enum ExpectedFraming {
    Exact(FramingFailure),
    OversizeFrame { limit_bytes: usize },
}

impl ExpectedFraming {
    fn matches(&self, failure: &FramingFailure) -> bool {
        match self {
            Self::Exact(expected) => expected == failure,
            Self::OversizeFrame { limit_bytes } => matches!(
                failure,
                FramingFailure::OversizeFrame {
                    limit_bytes: observed_limit,
                    observed_bytes,
                } if observed_limit == limit_bytes && observed_bytes > limit_bytes
            ),
        }
    }
}

#[test]
fn framing_failures_are_typed_child_disposed_and_no_partial_events() {
    let cap_limits = RpcLimits {
        max_reassembled_bytes: 32,
        ..Default::default()
    };
    let large_chunk_payload = json!({
        "type": "message_end",
        "data": "x".repeat(64),
    });
    let cases = [
        (
            "oversize",
            json!({
                "steps": [
                    {"op": "emit", "frame": {"type": "notice", "message": "before-failure"}},
                    {"op": "emitOversize", "bytes": 1_100_000},
                ],
            }),
            RpcLimits::default(),
            ExpectedFraming::OversizeFrame {
                limit_bytes: MAX_FRAME_BYTES,
            },
        ),
        (
            "malformed_json",
            json!({
                "steps": [
                    {"op": "emit", "frame": {"type": "notice", "message": "before-failure"}},
                    {"op": "emitLine", "line": "{not valid json"},
                ],
            }),
            RpcLimits::default(),
            ExpectedFraming::Exact(FramingFailure::MalformedJson),
        ),
        (
            "invalid_chunk_base64",
            json!({
                "steps": [
                    {"op": "emit", "frame": {"type": "notice", "message": "before-failure"}},
                    {
                        "op": "emitLine",
                        "line": "{\"type\":\"rpc_chunk\",\"chunkId\":\"bad\",\"index\":0,\"total\":1,\"data\":\"%%%\"}",
                    },
                ],
            }),
            RpcLimits::default(),
            ExpectedFraming::Exact(FramingFailure::InvalidChunk {
                reason: ChunkErrorReason::InvalidBase64,
            }),
        ),
        (
            "invalid_chunk_order",
            json!({
                "steps": [
                    {"op": "emit", "frame": {"type": "notice", "message": "before-failure"}},
                    {
                        "op": "emitLine",
                        "line": "{\"type\":\"rpc_chunk\",\"chunkId\":\"ooo\",\"index\":1,\"total\":2,\"data\":\"AA==\"}",
                    },
                ],
            }),
            RpcLimits::default(),
            ExpectedFraming::Exact(FramingFailure::InvalidChunk {
                reason: ChunkErrorReason::UnexpectedIndex,
            }),
        ),
        (
            "reassembled_cap",
            json!({
                "steps": [
                    {"op": "emit", "frame": {"type": "notice", "message": "before-failure"}},
                    {
                        "op": "emitChunks",
                        "chunkId": "cap-1",
                        "frame": large_chunk_payload,
                        "chunkSize": 16,
                    },
                ],
            }),
            cap_limits,
            ExpectedFraming::Exact(FramingFailure::ReassembledCapExceeded {
                limit_bytes: 32,
                observed_bytes: 48,
            }),
        ),
        (
            "frame_error",
            json!({
                "steps": [
                    {"op": "emit", "frame": {"type": "notice", "message": "before-failure"}},
                    {"op": "emitLine", "line": "{\"type\":\"rpc_frame_error\",\"code\":\"bad\"}"},
                ],
            }),
            RpcLimits::default(),
            ExpectedFraming::Exact(FramingFailure::FrameError),
        ),
    ];

    for (name, scenario, limits, expected) in cases {
        let (connection, _dir) = scenario_connection(&scenario, limits);
        assert_eq!(recv_one(&connection)["type"], "ready", "case {name}");
        let event = connection
            .recv_frame_timeout(Duration::from_secs(2))
            .unwrap_or_else(|error| panic!("case {name}: recv event failed: {error}"))
            .unwrap_or_else(|| panic!("case {name}: event not delivered before failure"));
        assert_eq!(
            event,
            json!({"type": "notice", "message": "before-failure"}),
            "case {name}"
        );

        let failure = match connection.recv_frame_timeout(Duration::from_secs(2)) {
            Err(RpcFailure::Framing(failure)) => failure,
            other => panic!("case {name}: expected framing failure, got {other:?}"),
        };
        assert!(
            expected.matches(&failure),
            "case {name}: unexpected framing failure {failure:?}"
        );

        let started = Instant::now();
        assert!(
            connection.wait_for_exit(Duration::from_secs(2)).is_some(),
            "case {name}: child was not reaped"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "case {name}: child reaping took too long"
        );
        assert!(connection.is_disposed(), "case {name}: not disposed");
        assert_eq!(
            connection.recv_frame_timeout(Duration::from_millis(100)),
            Err(RpcFailure::Framing(failure)),
            "case {name}: expected no further frames"
        );
    }
}

#[test]
fn chunked_frames_reassemble_into_intact_event() {
    let frame = json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "content": "chunked payload ".repeat(40),
        },
    });
    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
        "steps": [{
            "op": "emitChunks",
            "chunkId": "chunk-1",
            "frame": frame.clone(),
            "chunkSize": 64,
        }],
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    assert_eq!(recv_one(&connection), frame);
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Ok(None)
    );
}

#[test]
fn omp_count_chunk_frames_reassemble_through_connection() {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    let frame = json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "content": "omp chunked payload ".repeat(40),
        },
    });
    let payload = serde_json::to_vec(&frame).expect("serialize payload");
    let chunk_size = 64;
    let count = payload.len().div_ceil(chunk_size);
    let steps: Vec<Value> = payload
        .chunks(chunk_size)
        .enumerate()
        .map(|(index, bytes)| {
            let line = json!({
                "type": "rpc_chunk",
                "chunkId": "omp-chunk-1",
                "index": index,
                "count": count,
                "byteLength": payload.len(),
                "data": STANDARD.encode(bytes),
            })
            .to_string();
            json!({"op": "emitLine", "line": line})
        })
        .collect();
    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
        "steps": steps,
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    assert_eq!(recv_one(&connection), frame);
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Ok(None)
    );
}

#[test]
fn conflicting_chunk_counts_fail_closed_without_partial_emit() {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    let payload = serde_json::to_vec(&json!({
        "type": "message_end",
        "data": "partial payload must not emit",
    }))
    .expect("serialize payload");
    let split = payload.len() / 2;
    let first_line = json!({
        "type": "rpc_chunk",
        "chunkId": "conflict-1",
        "index": 0,
        "count": 2,
        "data": STANDARD.encode(&payload[..split]),
    })
    .to_string();
    let conflict_line = json!({
        "type": "rpc_chunk",
        "chunkId": "conflict-1",
        "index": 1,
        "count": 2,
        "total": 3,
        "data": STANDARD.encode(&payload[split..]),
    })
    .to_string();
    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
        "steps": [
            {"op": "emitLine", "line": first_line},
            {"op": "emitLine", "line": conflict_line},
        ],
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    let expected = RpcFailure::Framing(FramingFailure::InvalidChunk {
        reason: ChunkErrorReason::ConflictingCountFields,
    });
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_secs(2)),
        Err(expected)
    );
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Err(RpcFailure::Framing(FramingFailure::InvalidChunk {
            reason: ChunkErrorReason::ConflictingCountFields,
        }))
    );
}

#[test]
fn outbound_overflow_is_reported_immediately_when_queue_full() {
    let limits = RpcLimits {
        outbound_queue_capacity: 2,
        ..Default::default()
    };
    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
    });
    let (connection, _dir) = scenario_connection(&scenario, limits);
    let payload = "x".repeat(256 * 1024);

    let started = Instant::now();
    let mut overflow = None;
    for _ in 0..16 {
        match connection.send_command("prompt", json!({"payload": payload.clone()})) {
            Ok(_) => {}
            Err(failure) => {
                overflow = Some(failure);
                break;
            }
        }
    }
    let failure = overflow.expect("outbound queue must overflow");
    assert_eq!(
        failure,
        RpcFailure::QueueOverflow {
            direction: QueueDirection::Outbound,
        }
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "outbound overflow took too long: {:?}",
        started.elapsed()
    );
}

fn wait_until(deadline: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if predicate() {
            return true;
        }
        if started.elapsed() >= deadline {
            return false;
        }
        thread::yield_now();
    }
}

#[test]
fn inbound_high_water_pauses_reader_and_resumes_in_order() {
    let limits = RpcLimits {
        inbound_high_water_frames: 2,
        inbound_low_water_frames: 1,
        inbound_max_frames: 3,
        ..Default::default()
    };
    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
        "steps": [
            {"op": "emit", "frame": {"type": "notice", "n": 1}},
            {"op": "emit", "frame": {"type": "notice", "n": 2}},
            {"op": "emit", "frame": {"type": "notice", "n": 3}},
            {"op": "emit", "frame": {"type": "notice", "n": 4}},
            {"op": "emit", "frame": {"type": "notice", "n": 5}},
        ],
    });
    let (connection, _dir) = scenario_connection(&scenario, limits);

    assert!(
        wait_until(Duration::from_secs(2), || connection.is_inbound_paused()),
        "reader did not pause at the inbound high-water mark"
    );

    let mut received = Vec::new();
    for _ in 0..5 {
        received.push(recv_one(&connection));
    }
    let expected: Vec<Value> = (1..=5).map(|n| json!({"type": "notice", "n": n})).collect();
    assert_eq!(received, expected);
    assert!(
        wait_until(Duration::from_secs(2), || !connection.is_inbound_paused()),
        "reader stayed paused after low-water drain"
    );
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Ok(None)
    );
}

#[test]
fn inbound_overflow_is_typed_and_disposes_child() {
    let limits = RpcLimits {
        inbound_high_water_frames: 2,
        inbound_low_water_frames: 1,
        inbound_max_frames: 1,
        ..Default::default()
    };
    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
        "steps": [
            {"op": "emit", "frame": {"type": "notice", "n": 1}},
            {"op": "emit", "frame": {"type": "notice", "n": 2}},
        ],
    });
    let (connection, _dir) = scenario_connection(&scenario, limits);

    assert!(
        wait_until(Duration::from_secs(2), || connection.is_disposed()),
        "connection did not terminate after inbound overflow"
    );
    assert_eq!(recv_one(&connection), json!({"type": "notice", "n": 1}));
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_secs(2)),
        Err(RpcFailure::QueueOverflow {
            direction: QueueDirection::Inbound,
        })
    );

    let started = Instant::now();
    assert!(
        connection.wait_for_exit(Duration::from_secs(2)).is_some(),
        "child was not disposed after inbound overflow"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(connection.is_disposed());
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Err(RpcFailure::QueueOverflow {
            direction: QueueDirection::Inbound,
        })
    );
}

#[test]
fn crash_reports_process_exited_with_code_after_ready() {
    let scenario = json!({
        "readStdin": false,
        "steps": [{"op": "crash", "code": 7}],
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    assert_eq!(recv_one(&connection)["type"], "ready");
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_secs(2)),
        Err(RpcFailure::ProcessExited { code: Some(7) })
    );
    assert_eq!(
        connection
            .wait_for_exit(Duration::from_secs(2))
            .and_then(|status| status.code()),
        Some(7)
    );
}

struct BrokenPipeWriter;

impl Write for BrokenPipeWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "child exited"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn child_exit_racing_with_host_write_reports_process_exited_not_io() {
    let gate = new_gate();
    let stdin_state = Arc::new(Mutex::new(FakeStdinState::default()));
    let kills = Arc::new(AtomicUsize::new(0));
    let connection = RpcConnection::from_parts(
        BrokenPipeWriter,
        BlockingReader {
            gate: Arc::clone(&gate),
        },
        FakeChild::new(
            FakeBehavior::Exited(7),
            Arc::clone(&stdin_state),
            Arc::clone(&kills),
        ),
        RpcLimits::default(),
    )
    .expect("build connection");

    connection
        .send_command("prompt", json!({"prompt": "write fails after child exit"}))
        .expect("enqueue command");
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_secs(2)),
        Err(RpcFailure::ProcessExited { code: Some(7) }),
        "a host write racing a real child exit must surface ProcessExited"
    );
    assert!(connection.is_disposed());
    release_gate(&gate);
}

#[test]
fn stderr_lines_are_bounded_redacted_and_logged_through_tracing() {
    install_trace_capture();
    const LOADED_KEY: &str = "sk-stderr-loaded-key-sentinel-91bc44d2";
    const BEARER: &str = "stderr-bearer-token-5f31";
    const API_KEY: &str = "stderr-api-key-value-9a72";
    const OVERLONG_HEAD: &str = "STDERR_OVERLONG_HEAD_d0f2";
    const OVERLONG_TAIL: &str = "STDERR_OVERLONG_TAIL_MUST_NOT_LOG_c4a1";
    const OVERLONG_MARKER: &str = "[overlong stderr line dropped]";
    const AFTER_OVERLONG: &str = "STDERR_AFTER_OVERLONG_LINE_72de";

    let overlong = format!(
        "{OVERLONG_HEAD}{}{OVERLONG_TAIL}",
        "x".repeat(STDERR_LINE_MAX_BYTES + 4 * 1024)
    );
    let scenario = json!({
        "readStdin": false,
        "steps": [
            {"op": "emitStderr", "line": format!("provider key {LOADED_KEY} rejected")},
            {"op": "emitStderr", "line": format!("Authorization: Bearer {BEARER} api-key={API_KEY}")},
            {"op": "emitStderr", "line": overlong},
            {"op": "emitStderrBytes", "bytes": [0xff, 0xfe, b'\n']},
            {"op": "emitStderr", "line": AFTER_OVERLONG},
        ],
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("scenario.json");
    fs::write(
        &path,
        serde_json::to_vec(&scenario).expect("serialize scenario"),
    )
    .expect("write scenario");
    let mut command = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"));
    command.arg(&path).env_remove("TESSIK_OMP_STANDIN_SCENARIO");
    let mut redactor = Redactor::default();
    redactor.register_secret(Secret::new(LOADED_KEY));
    let connection =
        RpcConnection::spawn(command, RpcLimits::default(), redactor).expect("spawn connection");

    assert!(
        wait_until(Duration::from_secs(5), || {
            captured_log()
                .lock()
                .map(|captured| captured.contains(AFTER_OVERLONG))
                .unwrap_or(false)
        }),
        "stderr after overlong line was not logged or drained"
    );
    let captured = captured_log().lock().expect("captured log lock").clone();

    assert!(
        captured.contains("provider key [redacted] rejected"),
        "loaded key line was not logged redacted: {captured}"
    );
    assert!(
        !captured.contains(LOADED_KEY),
        "loaded key leaked: {captured}"
    );
    assert!(
        !captured.contains(BEARER),
        "bearer token leaked: {captured}"
    );
    assert!(!captured.contains(API_KEY), "api key leaked: {captured}");
    assert!(
        captured.contains("Bearer [redacted]") && captured.contains("api-key=[redacted]"),
        "credential header patterns were not redacted: {captured}"
    );
    assert!(
        !captured.contains(OVERLONG_HEAD),
        "overlong stderr line content was partially logged: {captured}"
    );
    assert!(
        !captured.contains(OVERLONG_TAIL),
        "overlong stderr tail beyond 16 KiB was logged: {captured}"
    );
    assert!(
        captured.contains(OVERLONG_MARKER),
        "overlong stderr line drop marker was not logged: {captured}"
    );
    assert!(
        captured.contains('\u{FFFD}'),
        "invalid UTF-8 stderr line was not logged lossily: {captured}"
    );

    connection.dispose();
}

#[test]
fn stderr_secret_crossing_16_kib_boundary_does_not_log_prefix_and_pipe_drains() {
    install_trace_capture();
    const LOADED_KEY: &str = "BNDSECRET_7c9d2e4f_loaded_provider_key";
    const LOADED_PREFIX: &str = "BNDSECRE";
    const BEARER: &str = "BEARPRFX_91a2c3d4_bearer_value";
    const BEARER_PREFIX: &str = "BEARPRFX";
    const API_KEY: &str = "APIKEYPRFX_55e8f1_api_key_value";
    const API_KEY_PREFIX: &str = "APIKEYPR";
    const AFTER: &str = "STDERR_AFTER_BOUNDARY_DRAIN_6ad3";

    let loaded_line = format!("{}{LOADED_KEY}", "l".repeat(STDERR_LINE_MAX_BYTES - 20));
    let bearer_header = format!("Authorization: Bearer {BEARER}");
    let bearer_line = format!(
        "{}{bearer_header}",
        "b".repeat(STDERR_LINE_MAX_BYTES - 22 - 20)
    );
    let api_header = format!("api-key={API_KEY}");
    let api_line = format!("{}{api_header}", "a".repeat(STDERR_LINE_MAX_BYTES - 8 - 20));
    let scenario = json!({
        "readStdin": false,
        "steps": [
            {"op": "emitStderr", "line": loaded_line},
            {"op": "emitStderr", "line": bearer_line},
            {"op": "emitStderr", "line": api_line},
            {"op": "emitStderr", "line": AFTER},
            {"op": "crash", "code": 0},
        ],
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("scenario.json");
    fs::write(
        &path,
        serde_json::to_vec(&scenario).expect("serialize scenario"),
    )
    .expect("write scenario");
    let mut command = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"));
    command.arg(&path).env_remove("TESSIK_OMP_STANDIN_SCENARIO");
    let mut redactor = Redactor::default();
    redactor.register_secret(Secret::new(LOADED_KEY));
    let connection =
        RpcConnection::spawn(command, RpcLimits::default(), redactor).expect("spawn connection");

    let captured = wait_for_captured_log_contains(Duration::from_secs(5), AFTER);
    for forbidden in [
        LOADED_KEY,
        LOADED_PREFIX,
        BEARER,
        BEARER_PREFIX,
        API_KEY,
        API_KEY_PREFIX,
    ] {
        assert!(
            !captured.contains(forbidden),
            "boundary-truncated credential `{forbidden}` leaked into trace logs: {captured}"
        );
    }
    assert!(
        captured.contains(AFTER),
        "stderr line after boundary-truncated lines was not logged: {captured}"
    );
    assert_eq!(
        connection
            .wait_for_exit(Duration::from_secs(2))
            .and_then(|status| status.code()),
        Some(0),
        "stderr pipe did not drain to child exit"
    );
    connection.dispose();
}

#[test]
fn spawn_with_missing_scenario_path_exits_with_code_2_and_drains_stderr() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("missing-scenario.json");
    let mut command = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"));
    command
        .arg(&missing)
        .env_remove("TESSIK_OMP_STANDIN_SCENARIO");
    let connection = RpcConnection::spawn(command, RpcLimits::default(), Redactor::default())
        .expect("spawn connection");

    let started = Instant::now();
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_secs(2)),
        Err(RpcFailure::ProcessExited { code: Some(2) }),
        "startup failure must surface as typed ProcessExited"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "startup failure took too long: {:?}",
        started.elapsed()
    );
    assert_eq!(
        connection
            .wait_for_exit(Duration::from_secs(2))
            .and_then(|status| status.code()),
        Some(2)
    );

    connection.dispose();
    assert!(connection.is_disposed());
}

struct DummyChild;

impl RpcChildHandle for DummyChild {
    fn kill(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        Ok(None)
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        Err(io::Error::other("dummy child"))
    }
}

struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

impl Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("capture lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn captured_lines(capture: &Arc<Mutex<Vec<u8>>>) -> Vec<Vec<u8>> {
    capture
        .lock()
        .expect("capture lock")
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

#[test]
fn send_frame_preserves_explicit_string_id_and_does_not_consume_command_ids() {
    let capture = Arc::new(Mutex::new(Vec::new()));
    let connection = RpcConnection::from_parts(
        CaptureWriter(Arc::clone(&capture)),
        io::empty(),
        DummyChild,
        RpcLimits::default(),
    )
    .expect("build connection");

    let frame = json!({
        "type": "host_tool_result",
        "id": "call-1",
        "result": {"content": [{"type": "text", "text": "hello"}]},
        "isError": false,
    });
    connection.send_frame(frame.clone()).expect("send frame");

    assert!(
        wait_until(Duration::from_secs(2), || {
            !captured_lines(&capture).is_empty()
        }),
        "writer did not flush send_frame line"
    );
    let lines = captured_lines(&capture);
    assert_eq!(lines.len(), 1);
    let parsed: Value = serde_json::from_slice(&lines[0]).expect("valid JSON line");
    assert_eq!(parsed, frame);
    assert_eq!(parsed["id"], json!("call-1"));
    assert!(parsed["id"].is_string());
    assert_eq!(
        lines[0],
        serde_json::to_vec(&frame).expect("serialize expected frame")
    );
    assert!(
        std::str::from_utf8(&lines[0])
            .expect("utf8 line")
            .contains("\"id\":\"call-1\""),
        "explicit string id was not written verbatim"
    );

    let command_id = connection
        .send_command("prompt", json!({"prompt": "after frame"}))
        .expect("send command");
    assert_eq!(command_id, 1, "send_frame must not consume command ids");

    assert!(
        wait_until(Duration::from_secs(2), || {
            captured_lines(&capture).len() >= 2
        }),
        "writer did not flush send_command line"
    );
    let lines = captured_lines(&capture);
    assert_eq!(lines.len(), 2);
    let second: Value = serde_json::from_slice(&lines[1]).expect("valid JSON line");
    assert_eq!(
        second,
        json!({"type": "prompt", "id": 1, "prompt": "after frame"})
    );

    connection.dispose();
    assert!(connection.is_disposed());
}

#[test]
fn send_frame_outbound_overflow_is_reported_immediately_when_queue_full() {
    let limits = RpcLimits {
        outbound_queue_capacity: 2,
        ..Default::default()
    };
    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
    });
    let (connection, _dir) = scenario_connection(&scenario, limits);
    let payload = "x".repeat(256 * 1024);
    let frame = json!({
        "type": "host_tool_result",
        "id": "call-overflow",
        "data": payload,
    });

    let started = Instant::now();
    let mut overflow = None;
    for _ in 0..16 {
        match connection.send_frame(frame.clone()) {
            Ok(()) => {}
            Err(failure) => {
                overflow = Some(failure);
                break;
            }
        }
    }
    let failure = overflow.expect("outbound queue must overflow");
    assert_eq!(
        failure,
        RpcFailure::QueueOverflow {
            direction: QueueDirection::Outbound,
        }
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "outbound overflow took too long: {:?}",
        started.elapsed()
    );
    connection.dispose();
}

#[test]
fn send_frame_requires_object_with_string_type_and_honors_command_cap() {
    let capture = Arc::new(Mutex::new(Vec::new()));
    let connection = RpcConnection::from_parts(
        CaptureWriter(Arc::clone(&capture)),
        io::empty(),
        DummyChild,
        RpcLimits::default(),
    )
    .expect("build connection");

    for invalid in [
        json!([1, 2, 3]),
        json!("host_tool_result"),
        Value::Null,
        json!({"id": "call-1"}),
        json!({"type": 7, "id": "call-1"}),
        json!({"type": null, "id": "call-1"}),
    ] {
        assert_eq!(
            connection.send_frame(invalid.clone()),
            Err(RpcFailure::Framing(FramingFailure::MalformedFrame)),
            "invalid frame {invalid}"
        );
    }

    let valid = json!({"type": "notice", "message": "valid"});
    connection.send_frame(valid.clone()).expect("valid frame");
    assert!(
        wait_until(Duration::from_secs(2), || {
            !captured_lines(&capture).is_empty()
        }),
        "writer did not flush valid frame"
    );
    let lines = captured_lines(&capture);
    assert_eq!(lines.len(), 1, "invalid frames must not be written");
    assert_eq!(
        serde_json::from_slice::<Value>(&lines[0]).expect("valid JSON line"),
        valid
    );
    connection.dispose();

    let limits = RpcLimits {
        max_host_command_bytes: 64,
        ..Default::default()
    };
    let capture = Arc::new(Mutex::new(Vec::new()));
    let connection = RpcConnection::from_parts(
        CaptureWriter(Arc::clone(&capture)),
        io::empty(),
        DummyChild,
        limits,
    )
    .expect("build capped connection");
    let oversized = json!({"type": "notice", "message": "x".repeat(100)});
    match connection.send_frame(oversized) {
        Err(RpcFailure::Framing(FramingFailure::OversizeCommand {
            limit_bytes,
            observed_bytes,
        })) => {
            assert_eq!(limit_bytes, 64);
            assert!(observed_bytes > 64, "observed_bytes={observed_bytes}");
        }
        other => panic!("expected OversizeCommand, got {other:?}"),
    }
    connection.dispose();
}

#[test]
fn command_params_accept_null_and_objects_and_reject_other_values() {
    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());

    assert_eq!(connection.send_command("ping", Value::Null), Ok(1));
    assert_eq!(
        connection.send_command("ping", json!({"flag": true})),
        Ok(2)
    );
    assert_eq!(
        connection.send_command("ping", json!([1, 2])),
        Err(RpcFailure::Framing(FramingFailure::MalformedFrame))
    );
    assert_eq!(
        connection.request("ping", json!("bad"), Duration::from_millis(10)),
        Err(RpcFailure::Framing(FramingFailure::MalformedFrame))
    );
}

#[derive(Default)]
struct FakeStdinState {
    writes: Vec<Vec<u8>>,
    events: Vec<&'static str>,
    closed: bool,
}

struct FakeStdin {
    state: Arc<Mutex<FakeStdinState>>,
}

impl Write for FakeStdin {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.state.lock().expect("fake stdin lock");
        state.writes.push(buf.to_vec());
        state.events.push("write");
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for FakeStdin {
    fn drop(&mut self) {
        let mut state = self.state.lock().expect("fake stdin lock");
        state.closed = true;
        state.events.push("close");
    }
}

#[derive(Clone, Copy)]
enum FakeBehavior {
    ExitOnStdinClose,
    ExitAfterKill,
    NeverExits,
    Exited(i32),
}

struct FakeChild {
    behavior: FakeBehavior,
    stdin: Arc<Mutex<FakeStdinState>>,
    kills: Arc<AtomicUsize>,
    status: Option<ExitStatus>,
}

impl FakeChild {
    fn new(
        behavior: FakeBehavior,
        stdin: Arc<Mutex<FakeStdinState>>,
        kills: Arc<AtomicUsize>,
    ) -> Self {
        Self {
            behavior,
            stdin,
            kills,
            status: None,
        }
    }
}

fn fake_exit_status(code: i32) -> ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(code << 8)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::ExitStatusExt;
        ExitStatus::from_raw(code as u32)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = code;
        unreachable!("unsupported platform")
    }
}

impl RpcChildHandle for FakeChild {
    fn kill(&mut self) -> io::Result<()> {
        self.kills.fetch_add(1, Ordering::SeqCst);
        self.stdin
            .lock()
            .expect("fake stdin lock")
            .events
            .push("kill");
        if matches!(self.behavior, FakeBehavior::ExitAfterKill) && self.status.is_none() {
            self.status = Some(fake_exit_status(3));
        }
        Ok(())
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let FakeBehavior::Exited(code) = self.behavior {
            let status = fake_exit_status(code);
            self.status = Some(status);
            return Ok(Some(status));
        }
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        if matches!(self.behavior, FakeBehavior::ExitOnStdinClose)
            && self.stdin.lock().expect("fake stdin lock").closed
        {
            let status = fake_exit_status(0);
            self.status = Some(status);
            return Ok(Some(status));
        }
        Ok(None)
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        match self.try_wait()? {
            Some(status) => Ok(status),
            None => Err(io::Error::other("fake child did not exit")),
        }
    }
}

fn fake_written_lines(state: &Arc<Mutex<FakeStdinState>>) -> Vec<String> {
    let state = state.lock().expect("fake stdin lock");
    let bytes: Vec<u8> = state.writes.iter().flatten().copied().collect();
    String::from_utf8(bytes)
        .expect("fake stdin utf8")
        .lines()
        .map(str::to_string)
        .collect()
}

type FakeConnection = (RpcConnection, Arc<Mutex<FakeStdinState>>, Arc<AtomicUsize>);

fn fake_connection(behavior: FakeBehavior, limits: RpcLimits) -> FakeConnection {
    let state = Arc::new(Mutex::new(FakeStdinState::default()));
    let kills = Arc::new(AtomicUsize::new(0));
    let connection = RpcConnection::from_parts(
        FakeStdin {
            state: Arc::clone(&state),
        },
        io::empty(),
        FakeChild::new(behavior, Arc::clone(&state), Arc::clone(&kills)),
        limits,
    )
    .expect("build fake connection");
    (connection, state, kills)
}

#[test]
fn dispose_gracefully_exits_before_kill_when_child_exits_on_stdin_close() {
    let (connection, state, kills) =
        fake_connection(FakeBehavior::ExitOnStdinClose, RpcLimits::default());
    let timing = DisposeTiming {
        graceful_wait: Duration::from_secs(2),
        kill_wait: Duration::from_secs(2),
    };

    let started = Instant::now();
    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: false,
        timing,
    });
    let elapsed = started.elapsed();

    assert_eq!(
        outcome,
        DisposeOutcome {
            exited_before_kill: true,
            forced_kill: false,
            exited: true,
            leftover_warning: false,
            status_code: Some(0),
        }
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "graceful exit took too long: {elapsed:?}"
    );
    assert_eq!(
        kills.load(Ordering::SeqCst),
        1,
        "process-tree kill must run even after the direct child exits gracefully"
    );
    assert!(state.lock().expect("fake stdin lock").closed);
    assert!(fake_written_lines(&state).is_empty());
    assert!(connection.is_disposed());
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Err(RpcFailure::Disposed)
    );
}

#[test]
fn dispose_gracefully_waits_then_forces_tree_kill_when_child_ignores_stdin_close() {
    let (connection, state, kills) =
        fake_connection(FakeBehavior::ExitAfterKill, RpcLimits::default());
    let timing = DisposeTiming {
        graceful_wait: Duration::from_millis(80),
        kill_wait: Duration::from_secs(1),
    };

    let started = Instant::now();
    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: false,
        timing,
    });
    let elapsed = started.elapsed();

    assert_eq!(
        outcome,
        DisposeOutcome {
            exited_before_kill: false,
            forced_kill: true,
            exited: true,
            leftover_warning: false,
            status_code: Some(3),
        }
    );
    assert!(
        elapsed >= Duration::from_millis(60),
        "dispose did not wait for the graceful window: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "forced dispose took too long: {elapsed:?}"
    );
    assert_eq!(kills.load(Ordering::SeqCst), 1);
    assert!(state.lock().expect("fake stdin lock").closed);
    assert!(connection.is_disposed());
}

#[test]
fn dispose_gracefully_warns_without_payload_when_child_never_exits() {
    install_trace_capture();
    let sentinel = "SENTINEL_PROCESS_TREE_PROMPT_7c2e";
    let (connection, state, kills) =
        fake_connection(FakeBehavior::NeverExits, RpcLimits::default());
    connection
        .send_command("prompt", json!({"prompt": sentinel}))
        .expect("send prompt before dispose");
    let timing = DisposeTiming {
        graceful_wait: Duration::from_millis(40),
        kill_wait: Duration::from_millis(40),
    };

    let started = Instant::now();
    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: false,
        timing,
    });
    let elapsed = started.elapsed();

    assert_eq!(
        outcome,
        DisposeOutcome {
            exited_before_kill: false,
            forced_kill: true,
            exited: false,
            leftover_warning: true,
            status_code: None,
        }
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "stubborn child dispose was not bounded: {elapsed:?}"
    );
    assert_eq!(kills.load(Ordering::SeqCst), 1);
    assert!(
        fake_written_lines(&state)
            .iter()
            .any(|line| line.contains(sentinel)),
        "test prompt was not written to fake stdin"
    );
    let captured = captured_log().lock().expect("captured log lock").clone();
    assert!(
        captured.contains("RPC child process tree did not exit cleanly during dispose"),
        "missing leftover-process warning in trace capture: {captured}"
    );
    assert!(
        !captured.contains(sentinel),
        "leftover-process warning leaked connection payload: {captured}"
    );
    drop(connection);
}

#[test]
fn dispose_gracefully_sends_abort_before_closing_stdin() {
    let limits = RpcLimits {
        abort_command_timeout: Duration::from_millis(40),
        ..Default::default()
    };
    let (connection, state, kills) = fake_connection(FakeBehavior::ExitOnStdinClose, limits);
    let timing = DisposeTiming {
        graceful_wait: Duration::from_secs(2),
        kill_wait: Duration::from_secs(1),
    };

    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: true,
        timing,
    });

    assert!(outcome.exited_before_kill);
    assert!(!outcome.forced_kill);
    assert!(outcome.exited);
    assert_eq!(
        kills.load(Ordering::SeqCst),
        1,
        "process-tree kill must run after graceful direct-child exit"
    );
    let lines = fake_written_lines(&state);
    assert_eq!(lines.len(), 1, "expected exactly one abort command");
    let abort: Value = serde_json::from_str(&lines[0]).expect("abort command JSON");
    assert_eq!(abort["type"], "abort");
    assert!(abort["id"].is_u64());
    assert_eq!(
        state.lock().expect("fake stdin lock").events,
        vec!["write", "close", "kill"]
    );
}

#[test]
fn dispose_gracefully_does_not_wait_for_unacknowledged_abort() {
    let limits = RpcLimits::default();
    assert_eq!(
        limits.abort_command_timeout,
        Duration::from_secs(5),
        "test must exercise the default abort timeout"
    );
    let (connection, state, kills) = fake_connection(FakeBehavior::NeverExits, limits);
    let timing = DisposeTiming {
        graceful_wait: Duration::from_millis(60),
        kill_wait: Duration::from_millis(60),
    };

    let started = Instant::now();
    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: true,
        timing,
    });
    let elapsed = started.elapsed();

    assert_eq!(
        outcome,
        DisposeOutcome {
            exited_before_kill: false,
            forced_kill: true,
            exited: false,
            leftover_warning: true,
            status_code: None,
        }
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "dispose stalled on unacknowledged abort: {elapsed:?}"
    );
    assert_eq!(kills.load(Ordering::SeqCst), 1);
    let lines = fake_written_lines(&state);
    assert_eq!(lines.len(), 1, "expected exactly one abort command");
    let abort: Value = serde_json::from_str(&lines[0]).expect("abort command JSON");
    assert_eq!(abort["type"], "abort");
    assert!(abort["id"].is_u64());
    assert_eq!(
        state.lock().expect("fake stdin lock").events,
        vec!["write", "close", "kill"]
    );
}

#[test]
fn dispose_defaults_match_adr_0004_timing() {
    let timing = DisposeTiming::default();
    assert_eq!(timing.graceful_wait, DISPOSE_GRACEFUL_WAIT);
    assert_eq!(timing.kill_wait, DISPOSE_KILL_WAIT);
    assert_eq!(timing.graceful_wait, Duration::from_secs(5));
    assert_eq!(timing.kill_wait, Duration::from_secs(2));
    let options = DisposeOptions::default();
    assert_eq!(options.timing, timing);
    assert!(options.send_abort);
    assert_eq!(WRITER_DRAIN_TIMEOUT, Duration::from_millis(500));
    // Writer drain is coupled to the injected graceful window via min().
    assert_eq!(
        WRITER_DRAIN_TIMEOUT.min(timing.graceful_wait),
        WRITER_DRAIN_TIMEOUT
    );
    let short_graceful_wait = Duration::from_millis(50);
    assert_eq!(
        WRITER_DRAIN_TIMEOUT.min(short_graceful_wait),
        short_graceful_wait
    );
    // The shutdown window must bound every additive dispose phase: writer
    // drain, graceful wait, forced-kill wait, and post-kill thread join.
    let writer_drain = WRITER_DRAIN_TIMEOUT.min(timing.graceful_wait);
    let post_kill_join = WRITER_DRAIN_TIMEOUT.min(timing.kill_wait);
    assert_eq!(
        timing.graceful_wait + timing.kill_wait + writer_drain + post_kill_join,
        HUB_SHUTDOWN_WINDOW
    );
    assert_eq!(HUB_SHUTDOWN_WINDOW, Duration::from_secs(8));
}

#[test]
fn dispose_gracefully_real_child_exits_before_kill_on_stdin_eof() {
    let scenario = json!({"readStdin": true});
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());
    assert_eq!(recv_one(&connection)["type"], "ready");

    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: false,
        timing: DisposeTiming {
            graceful_wait: Duration::from_secs(2),
            kill_wait: Duration::from_secs(1),
        },
    });

    assert_eq!(
        outcome,
        DisposeOutcome {
            exited_before_kill: true,
            forced_kill: false,
            exited: true,
            leftover_warning: false,
            status_code: Some(0),
        }
    );
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Err(RpcFailure::Disposed)
    );
}

#[test]
fn dispose_gracefully_sends_abort_before_close_on_real_child() {
    let scenario = json!({
        "readStdin": true,
        "onCommand": {
            "abort": [{
                "op": "emit",
                "frame": {"type": "notice", "message": "abort-received"},
            }],
        },
    });
    let limits = RpcLimits {
        abort_command_timeout: Duration::from_millis(500),
        ..Default::default()
    };
    let (connection, _dir) = scenario_connection(&scenario, limits);
    assert_eq!(recv_one(&connection)["type"], "ready");

    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: true,
        timing: DisposeTiming {
            graceful_wait: Duration::from_secs(2),
            kill_wait: Duration::from_secs(1),
        },
    });

    assert!(outcome.exited_before_kill);
    assert!(!outcome.forced_kill);
    assert!(outcome.exited);
    assert!(!outcome.leftover_warning);
    assert_eq!(outcome.status_code, Some(0));
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_secs(1)),
        Ok(Some(json!({"type": "notice", "message": "abort-received"})))
    );
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Err(RpcFailure::Disposed)
    );
}

struct GatedFrameReader {
    gate: Gate,
    frame: Vec<u8>,
    delivered: bool,
}

impl Read for GatedFrameReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.delivered {
            return Ok(0);
        }
        let (lock, condvar) = &*self.gate;
        let mut state = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !state.released {
            state = condvar
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        drop(state);
        let mut line = self.frame.clone();
        line.push(b'\n');
        assert!(line.len() <= buf.len(), "test frame exceeds reader buffer");
        buf[..line.len()].copy_from_slice(&line);
        self.delivered = true;
        Ok(line.len())
    }
}

struct SignalingExitChild {
    stdin: Arc<Mutex<FakeStdinState>>,
    exit_polled: Arc<(Mutex<bool>, Condvar)>,
    status: Option<ExitStatus>,
}

impl RpcChildHandle for SignalingExitChild {
    fn kill(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        if self.stdin.lock().expect("fake stdin lock").closed {
            let status = fake_exit_status(0);
            self.status = Some(status);
            let (lock, condvar) = &*self.exit_polled;
            *lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            condvar.notify_all();
            return Ok(Some(status));
        }
        Ok(None)
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        match self.try_wait()? {
            Some(status) => Ok(status),
            None => Err(io::Error::other("fake child did not exit")),
        }
    }
}

#[test]
fn dispose_gracefully_drains_inbound_frames_before_closing_queue() {
    let gate = new_gate();
    let stdin_state = Arc::new(Mutex::new(FakeStdinState::default()));
    let exit_polled = Arc::new((Mutex::new(false), Condvar::new()));
    let connection = Arc::new(
        RpcConnection::from_parts(
            FakeStdin {
                state: Arc::clone(&stdin_state),
            },
            GatedFrameReader {
                gate: Arc::clone(&gate),
                frame: serde_json::to_vec(&json!({
                    "type": "notice",
                    "message": "emitted-before-exit",
                }))
                .expect("serialize frame"),
                delivered: false,
            },
            SignalingExitChild {
                stdin: Arc::clone(&stdin_state),
                exit_polled: Arc::clone(&exit_polled),
                status: None,
            },
            RpcLimits::default(),
        )
        .expect("build gated connection"),
    );
    let dispose_connection = Arc::clone(&connection);
    let dispose_thread = thread::spawn(move || {
        dispose_connection.dispose_gracefully(DisposeOptions {
            send_abort: false,
            timing: DisposeTiming {
                graceful_wait: Duration::from_secs(1),
                kill_wait: Duration::from_secs(1),
            },
        })
    });

    // Wait until dispose observed the child exit, then confirm it has not
    // closed the inbound queue while the reader still holds an in-flight
    // frame from before that exit.
    {
        let (lock, condvar) = &*exit_polled;
        let state = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (state, _) = condvar
            .wait_timeout_while(state, Duration::from_secs(2), |polled| !*polled)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(*state, "dispose never observed the child exit");
    }
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(50)),
        Ok(None),
        "dispose closed the inbound queue before the reader drained stdout"
    );

    release_gate(&gate);
    let outcome = dispose_thread.join().expect("dispose thread");
    assert!(outcome.exited_before_kill);
    assert!(outcome.exited);
    assert!(!outcome.forced_kill);
    assert!(!outcome.leftover_warning);
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_secs(1)),
        Ok(Some(
            json!({"type": "notice", "message": "emitted-before-exit"})
        ))
    );
    assert_eq!(
        connection.recv_frame_timeout(Duration::from_millis(100)),
        Err(RpcFailure::Disposed)
    );
}

struct GateState {
    writer_started: bool,
    released: bool,
}

type Gate = Arc<(Mutex<GateState>, Condvar)>;

fn new_gate() -> Gate {
    Arc::new((
        Mutex::new(GateState {
            writer_started: false,
            released: false,
        }),
        Condvar::new(),
    ))
}

fn release_gate(gate: &Gate) {
    let (lock, condvar) = &**gate;
    let mut state = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.released = true;
    condvar.notify_all();
}

struct BlockingWriter {
    gate: Gate,
}

impl Write for BlockingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let (lock, condvar) = &*self.gate;
        let mut state = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.writer_started = true;
        condvar.notify_all();
        while !state.released {
            state = condvar
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct BlockingReader {
    gate: Gate,
}

impl Read for BlockingReader {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        let (lock, condvar) = &*self.gate;
        let mut state = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !state.released {
            state = condvar
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "released"))
    }
}

#[test]
fn dispose_gracefully_is_bounded_when_writer_is_wedged_with_queued_commands() {
    let gate = new_gate();
    let stdin_state = Arc::new(Mutex::new(FakeStdinState::default()));
    let kills = Arc::new(AtomicUsize::new(0));
    let connection = RpcConnection::from_parts(
        BlockingWriter {
            gate: Arc::clone(&gate),
        },
        BlockingReader {
            gate: Arc::clone(&gate),
        },
        FakeChild::new(
            FakeBehavior::NeverExits,
            Arc::clone(&stdin_state),
            Arc::clone(&kills),
        ),
        RpcLimits::default(),
    )
    .expect("build blocked connection");

    connection
        .send_command("prompt", json!({"prompt": "first"}))
        .expect("enqueue first command");
    {
        let (lock, condvar) = &*gate;
        let mut state = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !state.writer_started {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "writer never started writing");
            let (guard, _) = condvar
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = guard;
        }
    }
    // The writer is parked inside write_all for the first command; this
    // second 64 KiB command stays queued behind it.
    connection
        .send_command("prompt", json!({"prompt": "x".repeat(64 * 1024)}))
        .expect("enqueue queued command");

    let timing = DisposeTiming {
        graceful_wait: Duration::from_millis(50),
        kill_wait: Duration::from_millis(50),
    };
    let started = Instant::now();
    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: false,
        timing,
    });
    let elapsed = started.elapsed();

    assert_eq!(
        outcome,
        DisposeOutcome {
            exited_before_kill: false,
            forced_kill: true,
            exited: false,
            leftover_warning: true,
            status_code: None,
        }
    );
    assert!(
        elapsed >= timing.graceful_wait + timing.kill_wait,
        "dispose did not honor the bounded waits: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "wedged writer prevented bounded dispose: {elapsed:?}"
    );
    assert_eq!(kills.load(Ordering::SeqCst), 1);
    assert!(connection.is_disposed());

    // Unblock the detached transport threads so the test leaves none parked.
    release_gate(&gate);
}

#[test]
fn dispose_gracefully_is_bounded_when_reader_blocks_on_an_open_pipe() {
    let gate = new_gate();
    let stdin_state = Arc::new(Mutex::new(FakeStdinState::default()));
    let kills = Arc::new(AtomicUsize::new(0));
    let connection = RpcConnection::from_parts(
        io::sink(),
        BlockingReader {
            gate: Arc::clone(&gate),
        },
        FakeChild::new(
            FakeBehavior::ExitAfterKill,
            Arc::clone(&stdin_state),
            Arc::clone(&kills),
        ),
        RpcLimits::default(),
    )
    .expect("build blocked-reader connection");

    let timing = DisposeTiming {
        graceful_wait: Duration::from_millis(30),
        kill_wait: Duration::from_millis(40),
    };
    let started = Instant::now();
    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: false,
        timing,
    });
    let elapsed = started.elapsed();

    assert_eq!(
        outcome,
        DisposeOutcome {
            exited_before_kill: false,
            forced_kill: true,
            exited: true,
            leftover_warning: false,
            status_code: Some(3),
        }
    );
    assert!(
        elapsed >= timing.graceful_wait,
        "dispose did not honor the graceful wait: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "blocked reader pipe extended dispose beyond its bound: {elapsed:?}"
    );
    assert_eq!(kills.load(Ordering::SeqCst), 1);
    assert!(connection.is_disposed());
    release_gate(&gate);
}

#[test]
fn dispose_gracefully_is_bounded_when_reader_is_paused_at_inbound_high_water() {
    let limits = RpcLimits {
        inbound_high_water_frames: 2,
        inbound_low_water_frames: 1,
        inbound_max_frames: 3,
        ..Default::default()
    };
    let scenario = json!({
        "emitReady": false,
        "readStdin": false,
        "steps": [
            {"op": "emit", "frame": {"type": "notice", "n": 1}},
            {"op": "emit", "frame": {"type": "notice", "n": 2}},
            {"op": "emit", "frame": {"type": "notice", "n": 3}},
            {"op": "emit", "frame": {"type": "notice", "n": 4}},
        ],
    });
    let (connection, _dir) = scenario_connection(&scenario, limits);
    assert!(
        wait_until(Duration::from_secs(2), || connection.is_inbound_paused()),
        "reader did not pause at the inbound high-water mark"
    );

    let timing = DisposeTiming {
        graceful_wait: Duration::from_millis(50),
        kill_wait: Duration::from_secs(1),
    };
    let started = Instant::now();
    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: false,
        timing,
    });
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(2),
        "paused inbound reader blocked dispose: {elapsed:?}"
    );
    assert!(!outcome.exited_before_kill);
    assert!(outcome.forced_kill);
    assert!(outcome.exited);
    assert!(!outcome.leftover_warning);
    assert!(connection.is_disposed());
}

#[cfg(target_os = "linux")]
fn pid_alive(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.chars().next())
            .is_some_and(|state| state != 'Z' && state != 'X'),
        Err(_) => false,
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn pid_alive(pid: u32) -> bool {
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    match kill(Pid::from_raw(pid as i32), None) {
        Ok(()) | Err(Errno::EPERM) => true,
        Err(_) => false,
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut exit_code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        ok != 0 && exit_code == STILL_ACTIVE as u32
    }
}

#[cfg(not(any(unix, windows)))]
fn pid_alive(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn force_kill(pid: u32) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    let _ = kill(Pid::from_raw(pid as i32), Signal::SIGKILL);
}

#[cfg(windows)]
fn force_kill(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F", "/T"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

#[cfg(not(any(unix, windows)))]
fn force_kill(_pid: u32) {}

#[cfg(any(unix, windows))]
struct DescendantGuard {
    pids: Vec<u32>,
}

#[cfg(any(unix, windows))]
impl DescendantGuard {
    fn new(pids: Vec<u32>) -> Self {
        Self { pids }
    }
}

#[cfg(any(unix, windows))]
impl Drop for DescendantGuard {
    fn drop(&mut self) {
        for pid in &self.pids {
            force_kill(*pid);
        }
    }
}

#[cfg(any(unix, windows))]
fn wait_for_dead(pids: &[u32], timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if pids.iter().all(|pid| !pid_alive(*pid)) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(any(unix, windows))]
#[test]
fn dispose_gracefully_graceful_exit_removes_surviving_descendants() {
    let dir = tempfile::tempdir().expect("tempdir");
    let scenario_path = dir.path().join("scenario.json");
    let observation_path = dir.path().join("observation.json");
    let scenario = json!({
        "spawnDescendant": true,
        "descendantDelayMs": 0,
        "readStdin": true,
        "observationPath": observation_path.to_string_lossy(),
    });
    fs::write(
        &scenario_path,
        serde_json::to_vec(&scenario).expect("serialize scenario"),
    )
    .expect("write scenario");
    let mut command = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"));
    command
        .arg(&scenario_path)
        .env_remove("TESSIK_OMP_STANDIN_SCENARIO");
    let connection =
        RpcConnection::spawn(command, RpcLimits::default(), Redactor::default()).expect("spawn");
    assert_eq!(recv_one(&connection)["type"], "ready");

    let deadline = Instant::now() + Duration::from_secs(5);
    let observation = loop {
        if let Ok(bytes) = fs::read(&observation_path)
            && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
            && value["descendantPids"]
                .as_array()
                .is_some_and(|pids| pids.len() >= 2)
        {
            break value;
        }
        assert!(
            Instant::now() < deadline,
            "descendant observation was not written"
        );
        thread::sleep(Duration::from_millis(5));
    };
    let pids: Vec<u32> = observation["descendantPids"]
        .as_array()
        .expect("descendantPids array")
        .iter()
        .map(|pid| u32::try_from(pid.as_u64().expect("pid number")).expect("pid fits u32"))
        .collect();
    let guard = DescendantGuard::new(pids.clone());
    for &pid in &pids {
        assert!(
            pid_alive(pid),
            "descendant {pid} should be alive before dispose"
        );
    }

    let timing = DisposeTiming {
        graceful_wait: Duration::from_secs(2),
        kill_wait: Duration::from_secs(1),
    };
    let started = Instant::now();
    let outcome = connection.dispose_gracefully(DisposeOptions {
        send_abort: false,
        timing,
    });
    let elapsed = started.elapsed();

    assert_eq!(
        outcome,
        DisposeOutcome {
            exited_before_kill: true,
            forced_kill: false,
            exited: true,
            leftover_warning: false,
            status_code: Some(0),
        }
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "graceful dispose did not return promptly: {elapsed:?}"
    );
    assert!(
        wait_for_dead(&pids, Duration::from_secs(3)),
        "descendants survived graceful dispose: {pids:?}"
    );
    for &pid in &pids {
        assert!(
            !pid_alive(pid),
            "descendant {pid} should be dead after dispose"
        );
    }
    drop(guard);
}

fn assert_absent_fields(entry: &Value, fields: &[&str]) {
    let object = entry.as_object().expect("control command object");
    for field in fields {
        assert!(
            !object.contains_key(*field),
            "unexpected `{field}` field in {entry}"
        );
    }
}

#[test]
fn typed_session_commands_send_exact_payloads_and_correlate_results() {
    let dir = tempfile::tempdir().expect("tempdir");
    let observation_path = dir.path().join("observation.json");
    let scenario = json!({
        "observationPath": observation_path.to_string_lossy(),
        "onCommand": {
            "prompt": [{
                "op": "emit",
                "frame": {"type": "prompt_result", "success": true},
            }],
        },
    });
    let (connection, _scenario_dir) = scenario_connection(&scenario, RpcLimits::default());
    assert_eq!(recv_one(&connection)["type"], "ready");

    let steer = connection.steer("steer now").expect("steer");
    assert_eq!(steer["type"], "steer_result");
    assert_eq!(steer["id"], 1);
    assert_eq!(steer["success"], true);

    let follow_up = connection.follow_up("later").expect("follow_up");
    assert_eq!(follow_up["type"], "follow_up_result");
    assert_eq!(follow_up["id"], 2);
    assert_eq!(follow_up["success"], true);

    let compact = connection.compact(None).expect("compact");
    assert_eq!(compact["type"], "compact_result");
    assert_eq!(compact["id"], 3);
    assert_eq!(compact["success"], true);

    let compact_custom = connection
        .compact(Some("keep tests"))
        .expect("compact custom");
    assert_eq!(compact_custom["type"], "compact_result");
    assert_eq!(compact_custom["id"], 4);
    assert_eq!(compact_custom["success"], true);

    let set_model = connection
        .set_model("deepseek", "deepseek-chat")
        .expect("set_model");
    assert_eq!(set_model["type"], "set_model_result");
    assert_eq!(set_model["id"], 5);
    assert_eq!(set_model["success"], true);

    let thinking = connection
        .set_thinking_level("high")
        .expect("set_thinking_level");
    assert_eq!(thinking["type"], "set_thinking_level_result");
    assert_eq!(thinking["id"], 6);
    assert_eq!(thinking["success"], true);

    let prompt_id = connection.send_prompt("hello prompt").expect("prompt");
    assert_eq!(prompt_id, 7);

    let prompt_result = recv_one(&connection);
    assert_eq!(prompt_result["type"], "prompt_result");
    assert_eq!(prompt_result["success"], true);

    // The stand-in persists each control command before writing its response
    // frame, so the observation file is complete once the last result arrives.
    let bytes = fs::read(&observation_path).expect("observation file");
    let observation: Value = serde_json::from_slice(&bytes).expect("observation JSON");
    let commands = observation["lifecycle"]["controlCommands"]
        .as_array()
        .expect("controlCommands array");
    let find = |id: u64| {
        commands
            .iter()
            .find(|entry| entry["id"] == id)
            .unwrap_or_else(|| panic!("missing observed command id {id}"))
    };

    let steer = find(1);
    assert_eq!(steer["type"], "steer");
    assert_eq!(steer["message"], "steer now");
    assert_absent_fields(
        steer,
        &[
            "images",
            "streamingBehavior",
            "customInstructions",
            "provider",
            "modelId",
            "level",
            "tools",
        ],
    );

    let follow_up = find(2);
    assert_eq!(follow_up["type"], "follow_up");
    assert_eq!(follow_up["message"], "later");
    assert_absent_fields(
        follow_up,
        &[
            "images",
            "streamingBehavior",
            "customInstructions",
            "provider",
            "modelId",
            "level",
        ],
    );

    let compact = find(3);
    assert_eq!(compact["type"], "compact");
    assert_absent_fields(compact, &["customInstructions", "message"]);

    let compact_custom = find(4);
    assert_eq!(compact_custom["type"], "compact");
    assert_eq!(compact_custom["customInstructions"], "keep tests");
    assert_absent_fields(compact_custom, &["message"]);

    let set_model = find(5);
    assert_eq!(set_model["type"], "set_model");
    assert_eq!(set_model["provider"], "deepseek");
    assert_eq!(set_model["modelId"], "deepseek-chat");
    assert_absent_fields(set_model, &["level", "message"]);

    let thinking = find(6);
    assert_eq!(thinking["type"], "set_thinking_level");
    assert_eq!(thinking["level"], "high");
    assert_absent_fields(thinking, &["provider", "modelId", "message"]);

    let prompt = find(7);
    assert_eq!(prompt["type"], "prompt");
    assert_eq!(prompt["message"], "hello prompt");
    assert_absent_fields(prompt, &["prompt", "customInstructions", "modelId"]);

    connection.dispose();
}

#[test]
fn typed_session_command_refusals_return_flat_result_frames() {
    let scenario = json!({
        "steer": {"reply": "refuse"},
        "followUp": {"reply": "refuse"},
        "compact": {"reply": "refuse"},
        "setModel": {"reply": "refuse"},
        "setThinkingLevel": {"reply": "refuse"},
    });
    let (connection, _dir) = scenario_connection(&scenario, RpcLimits::default());
    assert_eq!(recv_one(&connection)["type"], "ready");

    let cases = [
        (connection.steer("m").expect("steer"), "steer_result", 1),
        (
            connection.follow_up("m").expect("follow_up"),
            "follow_up_result",
            2,
        ),
        (
            connection.compact(None).expect("compact"),
            "compact_result",
            3,
        ),
        (
            connection.set_model("p", "m").expect("set_model"),
            "set_model_result",
            4,
        ),
        (
            connection.set_thinking_level("l").expect("thinking"),
            "set_thinking_level_result",
            5,
        ),
    ];
    for (response, frame_type, id) in cases {
        assert_eq!(response["type"], frame_type);
        assert_eq!(response["id"], id);
        assert_eq!(response["success"], false);
        assert_eq!(response["error"], "refused");
    }

    connection.dispose();
}

#[test]
fn typed_session_command_timeouts_are_typed_and_ignore_returns_no_response() {
    let control_timeout = Duration::from_millis(30);
    let limits = RpcLimits {
        control_command_timeout: control_timeout,
        ..Default::default()
    };
    let scenario = json!({
        "steer": {"reply": "ignore"},
        "followUp": {"reply": "ignore"},
        "compact": {"reply": "ignore"},
        "setModel": {"reply": "ignore"},
        "setThinkingLevel": {"reply": "ignore"},
    });
    let (connection, _dir) = scenario_connection(&scenario, limits);
    assert_eq!(recv_one(&connection)["type"], "ready");

    let checks: Vec<(&str, Result<Value, RpcFailure>, CommandKind)> = vec![
        ("steer", connection.steer("m"), CommandKind::Steer),
        (
            "follow_up",
            connection.follow_up("m"),
            CommandKind::FollowUp,
        ),
        ("compact", connection.compact(None), CommandKind::Compact),
        (
            "set_model",
            connection.set_model("p", "m"),
            CommandKind::SetModel,
        ),
        (
            "set_thinking_level",
            connection.set_thinking_level("high"),
            CommandKind::SetThinkingLevel,
        ),
    ];
    for (label, result, kind) in checks {
        assert_eq!(
            result,
            Err(RpcFailure::CommandTimeout {
                command: kind,
                timeout: control_timeout,
            }),
            "{label}"
        );
    }

    connection.dispose();
}
