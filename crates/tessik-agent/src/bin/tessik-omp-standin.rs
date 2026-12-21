//! Default scripted OMP RPC v2 child stand-in for TES-63 tests.
//!
//! Speaks framed JSONL over real pipes and never spawns a real OMP process.

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use tessik_agent::rpc::limits::{MAX_CHUNK_BYTES, MAX_FRAME_BYTES, MAX_REASSEMBLED_BYTES};
use tessik_agent::rpc::protocol::{
    ABORT_FRAME_TYPE, ABORT_RESULT_FRAME_TYPE, GET_STATE_FRAME_TYPE, GET_STATE_RESULT_FRAME_TYPE,
    HOST_TOOL_CALL_FRAME_TYPE, NEGOTIATE_PROTOCOL_FRAME_TYPE, NEGOTIATE_PROTOCOL_RESULT_FRAME_TYPE,
    NEGOTIATED_PROTOCOL_VERSION, READY_FRAME_TYPE, READY_PROTOCOL_VERSION,
    SET_HOST_TOOLS_FRAME_TYPE, SET_HOST_TOOLS_RESULT_FRAME_TYPE, chunk_frames,
};

const SCENARIO_ENV: &str = "TESSIK_OMP_STANDIN_SCENARIO";

fn main() {
    if let Err(error) = run() {
        eprintln!("tessik-omp-standin: {error}");
        std::process::exit(2);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum ReplyMode {
    #[default]
    Success,
    Refuse,
    Ignore,
}

fn empty_array() -> Value {
    Value::Array(Vec::new())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct Scenario {
    emit_ready: bool,
    ready_frame: Option<Value>,
    ready_delay_ms: u64,
    read_stdin: bool,
    negotiate: NegotiateConfig,
    get_state: GetStateConfig,
    set_host_tools: SetHostToolsConfig,
    abort: AbortConfig,
    steps: Vec<Step>,
    on_command: HashMap<String, Vec<Step>>,
}

impl Default for Scenario {
    fn default() -> Self {
        Self {
            emit_ready: true,
            ready_frame: None,
            ready_delay_ms: 0,
            read_stdin: true,
            negotiate: NegotiateConfig::default(),
            get_state: GetStateConfig::default(),
            set_host_tools: SetHostToolsConfig::default(),
            abort: AbortConfig::default(),
            steps: Vec::new(),
            on_command: HashMap::new(),
        }
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct NegotiateConfig {
    reply: ReplyMode,
    delay_ms: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct GetStateConfig {
    dump_tools: Value,
    reply: ReplyMode,
    delay_ms: u64,
}

impl Default for GetStateConfig {
    fn default() -> Self {
        Self {
            dump_tools: empty_array(),
            reply: ReplyMode::Success,
            delay_ms: 0,
        }
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct SetHostToolsConfig {
    tool_names: Option<Vec<String>>,
    reply: ReplyMode,
    delay_ms: u64,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct AbortConfig {
    reply: ReplyMode,
    delay_ms: u64,
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Step {
    Emit {
        frame: Value,
    },
    EmitLine {
        line: String,
    },
    EmitOversize {
        bytes: usize,
    },
    EmitChunks {
        chunk_id: String,
        frame: Value,
        chunk_size: Option<usize>,
    },
    EmitHostToolCall {
        id: String,
        tool_call_id: String,
        tool_name: String,
        arguments: Value,
    },
    Delay {
        ms: u64,
    },
    Crash {
        code: i32,
    },
}

fn run() -> Result<(), String> {
    let scenario = load_scenario()?;
    let mut stdout = io::stdout().lock();

    sleep_ms(scenario.ready_delay_ms);
    if scenario.emit_ready {
        let ready = scenario
            .ready_frame
            .clone()
            .unwrap_or_else(default_ready_frame);
        write_frame(&mut stdout, &ready)?;
    }
    execute_steps(&mut stdout, &scenario.steps)?;

    if !scenario.read_stdin {
        loop {
            thread::park();
        }
    }

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line.map_err(|error| format!("failed to read stdin: {error}"))?;
        let command: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(_) => continue,
        };
        if let Some(response) = control_response(&scenario, &command) {
            write_frame(&mut stdout, &response)?;
        }
        if let Some(frame_type) = command.get("type").and_then(Value::as_str)
            && let Some(steps) = scenario.on_command.get(frame_type)
        {
            execute_steps(&mut stdout, steps)?;
        }
    }
    Ok(())
}

fn load_scenario() -> Result<Scenario, String> {
    let path: Option<PathBuf> = std::env::args_os().nth(1).map(PathBuf::from).or_else(|| {
        std::env::var_os(SCENARIO_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    });
    let Some(path) = path else {
        return Ok(Scenario::default());
    };
    let display = path.display();
    let bytes =
        fs::read(&path).map_err(|error| format!("failed to read scenario {display}: {error}"))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("invalid scenario {display}: {error}"))
}

fn default_ready_frame() -> Value {
    json!({
        "type": READY_FRAME_TYPE,
        "protocolVersion": READY_PROTOCOL_VERSION,
        "supportedProtocolVersions": [READY_PROTOCOL_VERSION, NEGOTIATED_PROTOCOL_VERSION],
        "maxFrameBytes": MAX_FRAME_BYTES,
        "maxReassembledFrameBytes": MAX_REASSEMBLED_BYTES,
    })
}

fn control_response(scenario: &Scenario, command: &Value) -> Option<Value> {
    let frame_type = command.get("type").and_then(Value::as_str)?;
    let id = command.get("id").filter(|value| value.is_number()).cloned();
    let mut response = match frame_type {
        NEGOTIATE_PROTOCOL_FRAME_TYPE => {
            let config = &scenario.negotiate;
            sleep_ms(config.delay_ms);
            match config.reply {
                ReplyMode::Ignore => return None,
                ReplyMode::Success => json!({
                    "type": NEGOTIATE_PROTOCOL_RESULT_FRAME_TYPE,
                    "success": true,
                    "protocolVersion": NEGOTIATED_PROTOCOL_VERSION,
                }),
                ReplyMode::Refuse => json!({
                    "type": NEGOTIATE_PROTOCOL_RESULT_FRAME_TYPE,
                    "success": false,
                    "error": "protocol negotiation refused",
                }),
            }
        }
        GET_STATE_FRAME_TYPE => {
            let config = &scenario.get_state;
            sleep_ms(config.delay_ms);
            match config.reply {
                ReplyMode::Ignore => return None,
                ReplyMode::Success => json!({
                    "type": GET_STATE_RESULT_FRAME_TYPE,
                    "success": true,
                    "dumpTools": config.dump_tools.clone(),
                }),
                ReplyMode::Refuse => json!({
                    "type": GET_STATE_RESULT_FRAME_TYPE,
                    "success": false,
                    "error": "get_state refused",
                    "dumpTools": config.dump_tools.clone(),
                }),
            }
        }
        SET_HOST_TOOLS_FRAME_TYPE => {
            let config = &scenario.set_host_tools;
            sleep_ms(config.delay_ms);
            let tool_names = config
                .tool_names
                .clone()
                .unwrap_or_else(|| tool_names_from_command(command));
            match config.reply {
                ReplyMode::Ignore => return None,
                ReplyMode::Success => json!({
                    "type": SET_HOST_TOOLS_RESULT_FRAME_TYPE,
                    "success": true,
                    "toolNames": tool_names,
                }),
                ReplyMode::Refuse => json!({
                    "type": SET_HOST_TOOLS_RESULT_FRAME_TYPE,
                    "success": false,
                    "error": "set_host_tools refused",
                    "toolNames": tool_names,
                }),
            }
        }
        ABORT_FRAME_TYPE => {
            let config = &scenario.abort;
            sleep_ms(config.delay_ms);
            match config.reply {
                ReplyMode::Ignore => return None,
                ReplyMode::Success => json!({
                    "type": ABORT_RESULT_FRAME_TYPE,
                    "success": true,
                }),
                ReplyMode::Refuse => json!({
                    "type": ABORT_RESULT_FRAME_TYPE,
                    "success": false,
                    "error": "abort refused",
                }),
            }
        }
        _ => return None,
    };
    if let Some(id) = id {
        response["id"] = id;
    }
    Some(response)
}

fn execute_steps(stdout: &mut impl Write, steps: &[Step]) -> Result<(), String> {
    for step in steps {
        match step {
            Step::Emit { frame } => write_frame(stdout, frame)?,
            Step::EmitLine { line } => write_line(stdout, line)?,
            Step::EmitOversize { bytes } => {
                let line = oversize_line(*bytes)?;
                write_line(stdout, &line)?;
            }
            Step::EmitChunks {
                chunk_id,
                frame,
                chunk_size,
            } => {
                let payload = serde_json::to_vec(frame)
                    .map_err(|error| format!("serialize chunk frame: {error}"))?;
                let chunk_size = chunk_size.unwrap_or(MAX_CHUNK_BYTES);
                let chunks = chunk_frames(chunk_id, &payload, chunk_size)
                    .map_err(|error| format!("emitChunks: {error}"))?;
                for chunk in chunks {
                    write_frame(stdout, &chunk)?;
                }
            }
            Step::EmitHostToolCall {
                id,
                tool_call_id,
                tool_name,
                arguments,
            } => {
                let frame = json!({
                    "type": HOST_TOOL_CALL_FRAME_TYPE,
                    "id": id,
                    "toolCallId": tool_call_id,
                    "toolName": tool_name,
                    "arguments": arguments,
                });
                write_frame(stdout, &frame)?;
            }
            Step::Delay { ms } => sleep_ms(*ms),
            Step::Crash { code } => {
                stdout
                    .flush()
                    .map_err(|error| format!("flush stdout: {error}"))?;
                std::process::exit(*code);
            }
        }
    }
    Ok(())
}

fn oversize_line(bytes: usize) -> Result<String, String> {
    let base = serde_json::to_string(&json!({"type": "message_update", "data": ""}))
        .map_err(|error| format!("serialize oversize frame: {error}"))?
        .len();
    let padding = bytes.saturating_sub(base);
    let frame = json!({"type": "message_update", "data": "x".repeat(padding)});
    serde_json::to_string(&frame).map_err(|error| format!("serialize oversize frame: {error}"))
}

fn sleep_ms(ms: u64) {
    if ms > 0 {
        thread::sleep(Duration::from_millis(ms));
    }
}

fn tool_names_from_command(command: &Value) -> Vec<String> {
    command
        .get("tools")
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| {
                    tool.get("name")
                        .and_then(Value::as_str)
                        .or_else(|| tool.as_str())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn write_frame(stdout: &mut impl Write, frame: &Value) -> Result<(), String> {
    let line = serde_json::to_string(frame).map_err(|error| format!("serialize frame: {error}"))?;
    write_line(stdout, &line)
}

fn write_line(stdout: &mut impl Write, line: &str) -> Result<(), String> {
    stdout
        .write_all(line.as_bytes())
        .and_then(|()| stdout.write_all(b"\n"))
        .and_then(|()| stdout.flush())
        .map_err(|error| format!("write stdout: {error}"))
}
