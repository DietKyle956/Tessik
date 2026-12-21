use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(10);

struct Standin {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    _dir: Option<tempfile::TempDir>,
}

impl Standin {
    fn spawn_default() -> Self {
        Self::spawn_with_args(&[])
    }

    fn spawn_scenario(scenario: &Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scenario.json");
        fs::write(&path, serde_json::to_vec(scenario).unwrap()).unwrap();
        let mut standin = Self::spawn_with_args(&[path.to_str().unwrap()]);
        standin._dir = Some(dir);
        standin
    }

    fn spawn_with_args(args: &[&str]) -> Self {
        Self::spawn_command(args, None)
    }

    fn spawn_with_env(scenario_env: &str) -> Self {
        Self::spawn_command(&[], Some(scenario_env))
    }

    fn spawn_command(args: &[&str], scenario_env: Option<&str>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tessik-omp-standin"));
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match scenario_env {
            Some(value) => {
                command.env("TESSIK_OMP_STANDIN_SCENARIO", value);
            }
            None => {
                command.env_remove("TESSIK_OMP_STANDIN_SCENARIO");
            }
        }
        let mut child = command.spawn().expect("spawn stand-in");
        let stdin = child.stdin.take().expect("stdin pipe");
        let stdout = child.stdout.take().expect("stdout pipe");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        while line.ends_with('\n') || line.ends_with('\r') {
                            line.pop();
                        }
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            lines,
            _dir: None,
        }
    }

    fn send_line(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    fn send_json(&mut self, value: &Value) {
        self.send_line(&serde_json::to_string(value).unwrap());
    }

    fn recv_line(&self) -> String {
        self.lines
            .recv_timeout(TIMEOUT)
            .unwrap_or_else(|error| panic!("timed out waiting for stdout line: {error}"))
    }

    fn recv_json(&self) -> Value {
        let line = self.recv_line();
        serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("stdout line is not JSON {line:?}: {error}"))
    }

    fn expect_no_line(&self, wait: Duration) {
        match self.lines.recv_timeout(wait) {
            Err(RecvTimeoutError::Timeout) => {}
            other => panic!("expected no stdout line, got {other:?}"),
        }
    }

    fn close_stdin(&mut self) {
        self.stdin.take();
    }

    fn assert_running(&mut self, wait: Duration) {
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                panic!("stand-in exited early with {status}");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "stand-in did not exit within {TIMEOUT:?}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Standin {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn default_ready_frame_and_control_acks_echo_ids() {
    let mut standin = Standin::spawn_default();

    let ready = standin.recv_json();
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["protocolVersion"], 1);
    assert_eq!(ready["supportedProtocolVersions"], json!([1, 2]));
    assert_eq!(ready["maxFrameBytes"], 1048576);
    assert_eq!(ready["maxReassembledFrameBytes"], 67108864);

    standin.send_json(&json!({
        "type": "negotiate_protocol",
        "id": 7,
        "protocolVersion": 2,
    }));
    let negotiated = standin.recv_json();
    assert_eq!(
        negotiated,
        json!({
            "type": "negotiate_protocol_result",
            "id": 7,
            "success": true,
            "protocolVersion": 2,
        })
    );

    standin.send_json(&json!({"type": "get_state", "id": 8}));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "get_state_result",
            "id": 8,
            "success": true,
            "dumpTools": [],
        })
    );

    standin.send_json(&json!({
        "type": "set_host_tools",
        "id": 9,
        "tools": [{"name": "read_file"}, {"name": "search"}],
    }));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "set_host_tools_result",
            "id": 9,
            "success": true,
            "toolNames": ["read_file", "search"],
        })
    );

    standin.send_json(&json!({"type": "abort", "id": 10}));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "abort_result",
            "id": 10,
            "success": true,
        })
    );

    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

fn scenario_file(dir: &tempfile::TempDir, scenario: &Value) -> String {
    let path = dir.path().join("scenario.json");
    fs::write(&path, serde_json::to_vec(scenario).unwrap()).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn scenario_config_overrides_ready_dump_tools_tool_names_and_refusals() {
    let mut standin = Standin::spawn_scenario(&json!({
        "readyFrame": {
            "type": "ready",
            "protocolVersion": 2,
            "supportedProtocolVersions": [2],
            "maxFrameBytes": 4096,
            "maxReassembledFrameBytes": 8192,
        },
        "negotiate": {"reply": "refuse"},
        "getState": {"reply": "refuse", "dumpTools": [{"name": "custom_tool"}]},
        "setHostTools": {"toolNames": ["pinned_a", "pinned_b"]},
    }));

    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "ready",
            "protocolVersion": 2,
            "supportedProtocolVersions": [2],
            "maxFrameBytes": 4096,
            "maxReassembledFrameBytes": 8192,
        })
    );

    standin.send_json(&json!({"type": "negotiate_protocol", "id": 1}));
    let negotiate = standin.recv_json();
    assert_eq!(negotiate["type"], "negotiate_protocol_result");
    assert_eq!(negotiate["id"], 1);
    assert_eq!(negotiate["success"], false);
    assert!(
        negotiate["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );

    standin.send_json(&json!({"type": "get_state", "id": 2}));
    let state = standin.recv_json();
    assert_eq!(state["type"], "get_state_result");
    assert_eq!(state["id"], 2);
    assert_eq!(state["success"], false);
    assert_eq!(state["dumpTools"], json!([{"name": "custom_tool"}]));
    assert!(
        state["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );

    standin.send_json(&json!({
        "type": "set_host_tools",
        "id": 3,
        "tools": [{"name": "ignored"}],
    }));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "set_host_tools_result",
            "id": 3,
            "success": true,
            "toolNames": ["pinned_a", "pinned_b"],
        })
    );
}

#[test]
fn ignored_control_commands_emit_no_response() {
    let mut standin = Standin::spawn_scenario(&json!({
        "negotiate": {"reply": "ignore"},
        "getState": {"reply": "ignore"},
        "setHostTools": {"reply": "ignore"},
    }));

    standin.recv_json();
    standin.send_json(&json!({"type": "negotiate_protocol", "id": 1}));
    standin.send_json(&json!({"type": "get_state", "id": 2}));
    standin.send_json(&json!({"type": "set_host_tools", "id": 3, "tools": []}));
    standin.send_json(&json!({"type": "abort", "id": 4}));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "abort_result",
            "id": 4,
            "success": true,
        })
    );
}

#[test]
fn control_delay_waits_before_acknowledging() {
    let mut standin = Standin::spawn_scenario(&json!({
        "abort": {"delayMs": 150},
    }));
    standin.recv_json();

    let started = Instant::now();
    standin.send_json(&json!({"type": "abort", "id": 1}));
    let response = standin.recv_json();
    let elapsed = started.elapsed();

    assert_eq!(response["type"], "abort_result");
    assert!(
        elapsed >= Duration::from_millis(100),
        "abort acknowledgement arrived after {elapsed:?}"
    );
}

#[test]
fn scenario_path_from_env_is_used_when_no_argument() {
    let dir = tempfile::tempdir().unwrap();
    let path = scenario_file(
        &dir,
        &json!({
            "getState": {"dumpTools": ["env_tool"]},
        }),
    );
    let mut standin = Standin::spawn_with_env(&path);
    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({"type": "get_state", "id": 1}));
    let state = standin.recv_json();
    assert_eq!(state["success"], true);
    assert_eq!(state["dumpTools"], json!(["env_tool"]));
}

#[test]
fn scenario_path_argument_takes_precedence_over_env() {
    let dir = tempfile::tempdir().unwrap();
    let env_path = scenario_file(&dir, &json!({"getState": {"dumpTools": ["from_env"]}}));
    let arg_dir = tempfile::tempdir().unwrap();
    let arg_path = scenario_file(&arg_dir, &json!({"getState": {"dumpTools": ["from_arg"]}}));

    let mut standin = Standin::spawn_command(&[&arg_path], Some(&env_path));
    standin.recv_json();

    standin.send_json(&json!({"type": "get_state", "id": 1}));
    assert_eq!(standin.recv_json()["dumpTools"], json!(["from_arg"]));
}

#[test]
fn startup_errors_exit_2_with_concise_stderr() {
    let bin = env!("CARGO_BIN_EXE_tessik-omp-standin");

    let missing = Command::new(bin)
        .arg("/definitely/not/a/real/scenario.json")
        .env_remove("TESSIK_OMP_STANDIN_SCENARIO")
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    assert!(!missing.stderr.is_empty());

    let dir = tempfile::tempdir().unwrap();
    let malformed_path = dir.path().join("malformed.json");
    fs::write(&malformed_path, b"{").unwrap();
    let malformed = Command::new(bin)
        .arg(&malformed_path)
        .env_remove("TESSIK_OMP_STANDIN_SCENARIO")
        .output()
        .unwrap();
    assert_eq!(malformed.status.code(), Some(2));
    assert!(!malformed.stderr.is_empty());

    let unknown_path = dir.path().join("unknown.json");
    fs::write(&unknown_path, br#"{"notAField": true}"#).unwrap();
    let unknown = Command::new(bin)
        .arg(&unknown_path)
        .env_remove("TESSIK_OMP_STANDIN_SCENARIO")
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    assert!(!unknown.stderr.is_empty());
}

#[test]
fn ready_delay_and_emit_ready_false_are_honored() {
    let started = Instant::now();
    let mut delayed = Standin::spawn_scenario(&json!({
        "readyDelayMs": 150,
        "readStdin": false,
    }));
    assert_eq!(delayed.recv_json()["type"], "ready");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(100),
        "ready frame arrived after {elapsed:?}"
    );
    delayed.assert_running(Duration::from_millis(150));

    let silent = Standin::spawn_scenario(&json!({
        "emitReady": false,
        "readStdin": false,
        "steps": [{"op": "emit", "frame": {"type": "notice", "message": "no-ready"}}],
    }));
    assert_eq!(
        silent.recv_json(),
        json!({"type": "notice", "message": "no-ready"})
    );
}

#[test]
fn steps_emit_frames_and_raw_malformed_lines_in_order() {
    let standin = Standin::spawn_scenario(&json!({
        "readStdin": false,
        "steps": [
            {"op": "emit", "frame": {"type": "future_event", "payload": {"x": 1}}},
            {"op": "emitLine", "line": "{not valid json"},
            {"op": "emit", "frame": {"type": "notice", "message": "after-malformed"}},
        ],
    }));

    assert_eq!(standin.recv_json()["type"], "ready");
    assert_eq!(
        standin.recv_json(),
        json!({"type": "future_event", "payload": {"x": 1}})
    );
    assert_eq!(standin.recv_line(), "{not valid json");
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "after-malformed"})
    );
}

#[test]
fn emit_oversize_writes_valid_json_line_at_least_requested_bytes() {
    let requested = 1_100_000;
    let standin = Standin::spawn_scenario(&json!({
        "readStdin": false,
        "steps": [{"op": "emitOversize", "bytes": requested}],
    }));

    assert_eq!(standin.recv_json()["type"], "ready");
    let line = standin.recv_line();
    assert!(
        line.len() >= requested,
        "oversize line was only {} bytes",
        line.len()
    );
    let frame: Value = serde_json::from_str(&line).expect("oversize line is valid JSON");
    assert_eq!(frame["type"], "message_update");
    assert!(frame["data"].as_str().is_some_and(|data| !data.is_empty()));
}

#[test]
fn emit_chunks_splits_compact_frame_into_rpc_chunks() {
    let frame = json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "content": "chunked payload ".repeat(40),
        },
    });
    let standin = Standin::spawn_scenario(&json!({
        "readStdin": false,
        "steps": [{
            "op": "emitChunks",
            "chunkId": "chunk-1",
            "frame": frame,
            "chunkSize": 64,
        }],
    }));

    assert_eq!(standin.recv_json()["type"], "ready");

    let mut chunks = Vec::new();
    let mut total = None;
    loop {
        let chunk = standin.recv_json();
        assert_eq!(chunk["type"], "rpc_chunk");
        assert_eq!(chunk["chunkId"], "chunk-1");
        let chunk_total = chunk["total"].as_u64().expect("total") as usize;
        let index = chunk["index"].as_u64().expect("index") as usize;
        assert!(
            chunk_total > 1,
            "expected multiple chunks, got {chunk_total}"
        );
        if let Some(existing) = total {
            assert_eq!(existing, chunk_total);
        } else {
            total = Some(chunk_total);
        }
        assert_eq!(index, chunks.len());
        chunks.push(chunk);
        if chunks.len() == chunk_total {
            break;
        }
    }

    let mut decoded = Vec::new();
    for chunk in &chunks {
        let data = chunk["data"].as_str().expect("chunk data");
        decoded.extend(STANDARD.decode(data).expect("base64 chunk data"));
    }
    let expected = serde_json::to_vec(&frame).unwrap();
    assert_eq!(decoded, expected);
}

#[test]
fn host_tool_call_step_delay_and_crash_exit_code() {
    let mut standin = Standin::spawn_scenario(&json!({
        "steps": [
            {
                "op": "emitHostToolCall",
                "id": "call-1",
                "toolCallId": "tool-call-1",
                "toolName": "read_file",
                "arguments": {"path": "notes.txt"},
            },
            {"op": "delay", "ms": 150},
            {"op": "emit", "frame": {"type": "notice", "message": "after-delay"}},
        ],
    }));

    assert_eq!(standin.recv_json()["type"], "ready");
    let tool_call = standin.recv_json();
    assert_eq!(
        tool_call,
        json!({
            "type": "host_tool_call",
            "id": "call-1",
            "toolCallId": "tool-call-1",
            "toolName": "read_file",
            "arguments": {"path": "notes.txt"},
        })
    );
    let before_delay = Instant::now();
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "after-delay"})
    );
    assert!(
        before_delay.elapsed() >= Duration::from_millis(100),
        "delay step did not pause long enough"
    );
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));

    let mut crashing = Standin::spawn_scenario(&json!({
        "readStdin": false,
        "steps": [
            {"op": "emit", "frame": {"type": "notice", "message": "before-crash"}},
            {"op": "crash", "code": 7},
        ],
    }));
    assert_eq!(crashing.recv_json()["type"], "ready");
    assert_eq!(
        crashing.recv_json(),
        json!({"type": "notice", "message": "before-crash"})
    );
    assert_eq!(crashing.wait_exit().code(), Some(7));
}

#[test]
fn read_stdin_false_parks_after_initial_steps() {
    let mut standin = Standin::spawn_scenario(&json!({
        "readStdin": false,
        "steps": [{"op": "emit", "frame": {"type": "notice", "message": "parked"}}],
    }));

    assert_eq!(standin.recv_json()["type"], "ready");
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "parked"})
    );
    standin.expect_no_line(Duration::from_millis(50));
    standin.assert_running(Duration::from_millis(150));
}

#[test]
fn prompt_drives_host_tool_call_and_host_tool_result_follow_up() {
    let mut standin = Standin::spawn_scenario(&json!({
        "onCommand": {
            "prompt": [{
                "op": "emitHostToolCall",
                "id": "call-42",
                "toolCallId": "tool-call-42",
                "toolName": "read_file",
                "arguments": {"path": "README.md"},
            }],
            "host_tool_result": [{
                "op": "emit",
                "frame": {"type": "message_update", "data": {"text": "tool result received"}},
            }],
        },
    }));

    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({
        "type": "prompt",
        "id": 11,
        "prompt": "read the readme",
    }));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "host_tool_call",
            "id": "call-42",
            "toolCallId": "tool-call-42",
            "toolName": "read_file",
            "arguments": {"path": "README.md"},
        })
    );

    standin.send_json(&json!({
        "type": "host_tool_result",
        "id": "call-42",
        "toolCallId": "tool-call-42",
        "content": [{"type": "text", "text": "hello"}],
    }));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "message_update",
            "data": {"text": "tool result received"},
        })
    );

    standin.send_json(&json!({"type": "abort", "id": 12}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "abort_result", "id": 12, "success": true})
    );
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}

#[test]
fn on_command_runs_after_control_ack_and_for_unknown_commands() {
    let mut standin = Standin::spawn_scenario(&json!({
        "onCommand": {
            "negotiate_protocol": [{
                "op": "emit",
                "frame": {"type": "notice", "message": "after-negotiate"},
            }],
            "custom_event": [{
                "op": "emit",
                "frame": {"type": "notice", "message": "custom-triggered"},
            }],
        },
    }));

    assert_eq!(standin.recv_json()["type"], "ready");

    standin.send_json(&json!({"type": "negotiate_protocol", "id": 1}));
    assert_eq!(
        standin.recv_json(),
        json!({
            "type": "negotiate_protocol_result",
            "id": 1,
            "success": true,
            "protocolVersion": 2,
        })
    );
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "after-negotiate"})
    );

    standin.send_json(&json!({"type": "custom_event", "id": 2}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "notice", "message": "custom-triggered"})
    );

    standin.send_json(&json!({"type": "unconfigured_command", "id": 3}));
    standin.send_json(&json!({"type": "abort", "id": 4}));
    assert_eq!(
        standin.recv_json(),
        json!({"type": "abort_result", "id": 4, "success": true})
    );
    standin.close_stdin();
    assert_eq!(standin.wait_exit().code(), Some(0));
}
