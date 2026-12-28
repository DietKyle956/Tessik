//! Default scripted OMP RPC v2 child stand-in for TES-63 tests.
//!
//! Speaks framed JSONL over real pipes and never spawns a real OMP process.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use tessik_agent::omp::sha256_hex;
use tessik_agent::rpc::limits::{MAX_CHUNK_BYTES, MAX_FRAME_BYTES, MAX_REASSEMBLED_BYTES};
use tessik_agent::rpc::protocol::{
    ABORT_FRAME_TYPE, ABORT_RESULT_FRAME_TYPE, COMPACT_FRAME_TYPE, COMPACT_RESULT_FRAME_TYPE,
    FOLLOW_UP_FRAME_TYPE, FOLLOW_UP_RESULT_FRAME_TYPE, GET_STATE_FRAME_TYPE,
    GET_STATE_RESULT_FRAME_TYPE, HOST_TOOL_CALL_FRAME_TYPE, HOST_TOOL_RESULT_FRAME_TYPE,
    NEGOTIATE_PROTOCOL_FRAME_TYPE, NEGOTIATE_PROTOCOL_RESULT_FRAME_TYPE,
    NEGOTIATED_PROTOCOL_VERSION, PROMPT_FRAME_TYPE, READY_FRAME_TYPE, READY_PROTOCOL_VERSION,
    SET_HOST_TOOLS_FRAME_TYPE, SET_HOST_TOOLS_RESULT_FRAME_TYPE, SET_MODEL_FRAME_TYPE,
    SET_MODEL_RESULT_FRAME_TYPE, SET_THINKING_LEVEL_FRAME_TYPE,
    SET_THINKING_LEVEL_RESULT_FRAME_TYPE, STEER_FRAME_TYPE, STEER_RESULT_FRAME_TYPE, chunk_frames,
};
use tessik_agent::rpc::schema::canonical_schema_hash;

const SCENARIO_ENV: &str = "TESSIK_OMP_STANDIN_SCENARIO";
const OMP_SCENARIO_FILE: &str = "standin-scenario.json";
const OMP_OBSERVATION_FILE: &str = "standin-observation.json";
/// Hidden arg used by the stand-in to re-exec itself as a long-lived descendant.
const HELPER_FLAG: &str = "--tessik-standin-helper";

fn main() {
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some(depth) = helper_depth(&raw_args) {
        run_helper(depth);
    }
    if let Err(error) = run(&raw_args) {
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
    /// Emit real-OMP-style generic `response` envelopes and `parameters`-based
    /// dumpTools entries instead of the flattened stand-in frames.
    generic_responses: bool,
    negotiate: NegotiateConfig,
    get_state: GetStateConfig,
    set_host_tools: SetHostToolsConfig,
    abort: AbortConfig,
    steer: CommandReplyConfig,
    follow_up: CommandReplyConfig,
    compact: CommandReplyConfig,
    set_model: CommandReplyConfig,
    set_thinking_level: CommandReplyConfig,
    steps: Vec<Step>,
    on_command: HashMap<String, Vec<Step>>,
    on_command_sequence: HashMap<String, Vec<Vec<Step>>>,
    observation_path: Option<String>,
    observation_history_path: Option<String>,
    observe_paths: Vec<ObservePathConfig>,
    write_home_log: bool,
    fail_resume: bool,
    omit_session_file: bool,
    spawn_descendant: bool,
    descendant_delay_ms: u64,
    descendant_depth: u32,
    descendant_on_stdin_close: bool,
    ignore_stdin_close: bool,
    stay_alive_after_stdin_close_ms: u64,
}

impl Default for Scenario {
    fn default() -> Self {
        Self {
            emit_ready: true,
            ready_frame: None,
            ready_delay_ms: 0,
            read_stdin: true,
            generic_responses: false,
            negotiate: NegotiateConfig::default(),
            get_state: GetStateConfig::default(),
            set_host_tools: SetHostToolsConfig::default(),
            abort: AbortConfig::default(),
            steer: CommandReplyConfig::default(),
            follow_up: CommandReplyConfig::default(),
            compact: CommandReplyConfig::default(),
            set_model: CommandReplyConfig::default(),
            set_thinking_level: CommandReplyConfig::default(),
            steps: Vec::new(),
            on_command: HashMap::new(),
            on_command_sequence: HashMap::new(),
            observation_path: None,
            observation_history_path: None,
            observe_paths: Vec::new(),
            write_home_log: false,
            fail_resume: false,
            omit_session_file: false,
            spawn_descendant: false,
            descendant_delay_ms: 0,
            descendant_depth: 2,
            descendant_on_stdin_close: false,
            ignore_stdin_close: false,
            stay_alive_after_stdin_close_ms: 0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ObservePathConfig {
    name: String,
    path: String,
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
    stateful_tools: bool,
    builtin_tools: Vec<Value>,
    omit_host_tools: Vec<String>,
    duplicate_host_tools: Vec<String>,
    omit_host_schema_hash: Vec<String>,
    schema_hash_overrides: BTreeMap<String, String>,
    parameters_overrides: BTreeMap<String, Value>,
    omit_host_parameters: Vec<String>,
    omit_session_file: bool,
    model: Option<Value>,
}

impl Default for GetStateConfig {
    fn default() -> Self {
        Self {
            dump_tools: empty_array(),
            reply: ReplyMode::Success,
            delay_ms: 0,
            stateful_tools: false,
            builtin_tools: Vec::new(),
            omit_host_tools: Vec::new(),
            duplicate_host_tools: Vec::new(),
            omit_host_schema_hash: Vec::new(),
            schema_hash_overrides: BTreeMap::new(),
            parameters_overrides: BTreeMap::new(),
            omit_host_parameters: Vec::new(),
            omit_session_file: false,
            model: None,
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

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct CommandReplyConfig {
    reply: ReplyMode,
    delay_ms: u64,
    /// Optional raw flattened reply frame overriding `reply`, used to test
    /// acknowledgement shapes beyond the fixed success/refuse modes.
    frame: Option<Value>,
}

/// Stateful installed host tool map used by `statefulTools` get_state mode.
#[derive(Default)]
struct ToolSurface {
    installed: Vec<Value>,
    model: Option<Value>,
}

impl ToolSurface {
    fn install(&mut self, tools: Vec<Value>) {
        self.installed = tools;
    }

    fn dump_tools(&self, config: &GetStateConfig, generic_responses: bool) -> Value {
        if !config.stateful_tools {
            return config.dump_tools.clone();
        }
        let mut entries = config.builtin_tools.clone();
        for definition in &self.installed {
            let Some(name) = definition.get("name").and_then(Value::as_str) else {
                continue;
            };
            if config.omit_host_tools.iter().any(|omitted| omitted == name) {
                continue;
            }
            let entry = if generic_responses {
                let mut entry = serde_json::Map::new();
                entry.insert("name".to_string(), json!(name));
                if !config
                    .omit_host_parameters
                    .iter()
                    .any(|omitted| omitted == name)
                {
                    let parameters = config
                        .parameters_overrides
                        .get(name)
                        .cloned()
                        .or_else(|| definition.get("parameters").cloned())
                        .unwrap_or_else(|| json!({}));
                    entry.insert("parameters".to_string(), parameters);
                }
                if let Some(schema_hash) = config.schema_hash_overrides.get(name) {
                    entry.insert("schemaHash".to_string(), json!(schema_hash));
                }
                Value::Object(entry)
            } else if config
                .omit_host_schema_hash
                .iter()
                .any(|omitted| omitted == name)
            {
                json!({"name": name})
            } else {
                let schema_hash = config
                    .schema_hash_overrides
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| canonical_schema_hash(definition));
                json!({"name": name, "schemaHash": schema_hash})
            };
            entries.push(entry.clone());
            if config
                .duplicate_host_tools
                .iter()
                .any(|duplicate| duplicate == name)
            {
                entries.push(entry);
            }
        }
        Value::Array(entries)
    }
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
    EmitStderr {
        line: String,
    },
    EmitStderrBytes {
        bytes: Vec<u8>,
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

fn run(raw_args: &[OsString]) -> Result<(), String> {
    if is_omp_launch(raw_args) {
        let parsed = parse_launch_args(raw_args)?;
        let home = resolve_home(&parsed.flags);
        let scenario = load_omp_scenario(home.as_deref())?;
        let observer = Observer::new_omp(parsed, home, &scenario);
        run_scenario(scenario, observer)
    } else {
        let scenario = load_legacy_scenario(raw_args)?;
        let observer = Observer::new_legacy(raw_args, &scenario);
        run_scenario(scenario, observer)
    }
}

fn run_scenario(scenario: Scenario, mut observer: Observer) -> Result<(), String> {
    observer.record_started();
    if scenario.fail_resume && observer.flags.resume.is_some() {
        observer.record_exited(1);
        observer.persist()?;
        observer.append_history()?;
        std::process::exit(1);
    }
    let native_session = prepare_native_session(&observer.flags)?;
    if scenario.write_home_log {
        write_home_log()?;
    }
    if scenario.spawn_descendant {
        sleep_ms(scenario.descendant_delay_ms);
        let depth = scenario.descendant_depth.max(1);
        let pids = spawn_descendant_chain(depth)?;
        observer.extend_descendant_pids(pids);
    }
    observer.persist()?;

    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let mut surface = ToolSurface {
        installed: Vec::new(),
        model: scenario.get_state.model.clone(),
    };

    sleep_ms(scenario.ready_delay_ms);
    if scenario.emit_ready {
        let ready = scenario
            .ready_frame
            .clone()
            .unwrap_or_else(default_ready_frame);
        observer.record_ready();
        write_frame(&mut stdout, &ready)?;
        observer.persist()?;
    }
    execute_steps(&mut stdout, &mut stderr, &scenario.steps, &mut observer)?;

    if !scenario.read_stdin {
        loop {
            thread::park();
        }
    }

    let stdin = io::stdin();
    let mut on_command_cursor: HashMap<String, usize> = HashMap::new();
    for line in stdin.lock().lines() {
        let line = line.map_err(|error| format!("failed to read stdin: {error}"))?;
        let command: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let frame_type = command.get("type").and_then(Value::as_str);
        if let Some(frame_type) = frame_type {
            let id = command.get("id").filter(|value| value.is_number()).cloned();
            observer.record_control_command(frame_type, id, &command);
            if frame_type == HOST_TOOL_RESULT_FRAME_TYPE {
                observer.record_host_tool_result(command.clone());
            }
            observer.persist()?;
        }
        if let Some(response) =
            control_response(&scenario, &command, &mut surface, native_session.as_ref())
        {
            write_frame(&mut stdout, &response)?;
        }
        if let Some(frame_type) = frame_type
            && let Some(steps) = command_steps(&scenario, frame_type, &mut on_command_cursor)
        {
            execute_steps(&mut stdout, &mut stderr, steps, &mut observer)?;
        }
    }

    observer.record_stdin_closed();
    if scenario.descendant_on_stdin_close {
        let depth = scenario.descendant_depth.max(1);
        let pids = spawn_descendant_chain(depth)?;
        observer.extend_descendant_pids(pids);
    }
    observer.persist()?;

    if scenario.ignore_stdin_close {
        loop {
            thread::park();
        }
    }
    sleep_ms(scenario.stay_alive_after_stdin_close_ms);
    observer.record_exited(0);
    observer.persist()?;
    observer.append_history()?;
    Ok(())
}

fn command_steps<'a>(
    scenario: &'a Scenario,
    frame_type: &str,
    cursor: &mut HashMap<String, usize>,
) -> Option<&'a [Step]> {
    if let Some(sequence) = scenario.on_command_sequence.get(frame_type) {
        let next_index = cursor.entry(frame_type.to_owned()).or_insert(0);
        if let Some(steps) = sequence.get(*next_index) {
            *next_index += 1;
            return Some(steps.as_slice());
        }
    }
    scenario.on_command.get(frame_type).map(Vec::as_slice)
}

fn load_legacy_scenario(raw_args: &[OsString]) -> Result<Scenario, String> {
    let path: Option<PathBuf> = raw_args.first().map(PathBuf::from).or_else(|| {
        std::env::var_os(SCENARIO_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    });
    let Some(path) = path else {
        return Ok(Scenario::default());
    };
    read_scenario(&path)
}

fn read_scenario(path: &Path) -> Result<Scenario, String> {
    let display = path.display();
    let bytes =
        fs::read(path).map_err(|error| format!("failed to read scenario {display}: {error}"))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("invalid scenario {display}: {error}"))
}

fn load_omp_scenario(home: Option<&Path>) -> Result<Scenario, String> {
    let Some(home) = home else {
        return Ok(Scenario::default());
    };
    let path = home.join(OMP_SCENARIO_FILE);
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| format!("invalid scenario {}: {error}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Scenario::default()),
        Err(error) => Err(format!(
            "failed to read scenario {}: {error}",
            path.display()
        )),
    }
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

fn control_response(
    scenario: &Scenario,
    command: &Value,
    surface: &mut ToolSurface,
    session: Option<&NativeSession>,
) -> Option<Value> {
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
            let dump_tools = surface.dump_tools(config, scenario.generic_responses);
            match config.reply {
                ReplyMode::Ignore => return None,
                ReplyMode::Success => {
                    let mut response = json!({
                        "type": GET_STATE_RESULT_FRAME_TYPE,
                        "success": true,
                        "dumpTools": dump_tools,
                    });
                    if let Some(model) = &surface.model {
                        response["model"] = model.clone();
                    }
                    if let Some(session) = session {
                        response["sessionId"] = json!(session.id);
                        if !(scenario.omit_session_file || config.omit_session_file) {
                            response["sessionFile"] = json!(session.file);
                        }
                    }
                    response
                }
                ReplyMode::Refuse => json!({
                    "type": GET_STATE_RESULT_FRAME_TYPE,
                    "success": false,
                    "error": "get_state refused",
                    "dumpTools": dump_tools,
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
                ReplyMode::Success => {
                    let tools = command
                        .get("tools")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    surface.install(tools);
                    json!({
                        "type": SET_HOST_TOOLS_RESULT_FRAME_TYPE,
                        "success": true,
                        "toolNames": tool_names,
                    })
                }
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
        STEER_FRAME_TYPE => command_reply(&scenario.steer, STEER_RESULT_FRAME_TYPE)?,
        FOLLOW_UP_FRAME_TYPE => command_reply(&scenario.follow_up, FOLLOW_UP_RESULT_FRAME_TYPE)?,
        COMPACT_FRAME_TYPE => command_reply(&scenario.compact, COMPACT_RESULT_FRAME_TYPE)?,
        SET_MODEL_FRAME_TYPE => {
            let reply = command_reply(&scenario.set_model, SET_MODEL_RESULT_FRAME_TYPE)?;
            if reply.get("success").and_then(Value::as_bool) == Some(true)
                && surface.model.is_some()
                && let (Some(provider), Some(model_id)) = (
                    command.get("provider").and_then(Value::as_str),
                    command.get("modelId").and_then(Value::as_str),
                )
            {
                surface.model = Some(json!({"provider": provider, "id": model_id}));
            }
            reply
        }
        SET_THINKING_LEVEL_FRAME_TYPE => command_reply(
            &scenario.set_thinking_level,
            SET_THINKING_LEVEL_RESULT_FRAME_TYPE,
        )?,
        PROMPT_FRAME_TYPE if scenario.generic_responses => json!({
            "type": PROMPT_FRAME_TYPE,
            "success": true,
        }),
        _ => return None,
    };
    if let Some(id) = id {
        response["id"] = id;
    }
    if scenario.generic_responses {
        response = generic_response(frame_type, response);
    }
    Some(response)
}

/// Rewrite a flattened stand-in reply into real OMP's generic response
/// envelope: `{type:"response", id?, command, success, error?, data?}`.
fn generic_response(command: &str, flat: Value) -> Value {
    let mut envelope = serde_json::Map::new();
    envelope.insert("type".to_string(), json!("response"));
    if let Some(id) = flat.get("id") {
        envelope.insert("id".to_string(), id.clone());
    }
    envelope.insert("command".to_string(), json!(command));
    let success = flat
        .get("success")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    envelope.insert("success".to_string(), json!(success));
    let mut data = serde_json::Map::new();
    if let Some(object) = flat.as_object() {
        for (key, value) in object {
            if matches!(key.as_str(), "type" | "id" | "success" | "error" | "code") {
                continue;
            }
            data.insert(key.clone(), value.clone());
        }
    }
    if !data.is_empty() {
        envelope.insert("data".to_string(), Value::Object(data));
    }
    if let Some(error) = flat.get("error") {
        envelope.insert("error".to_string(), error.clone());
    }
    if let Some(code) = flat.get("code") {
        envelope.insert("code".to_string(), code.clone());
    }
    Value::Object(envelope)
}

fn command_reply(config: &CommandReplyConfig, result_frame_type: &str) -> Option<Value> {
    sleep_ms(config.delay_ms);
    if let Some(frame) = &config.frame {
        return Some(frame.clone());
    }
    match config.reply {
        ReplyMode::Ignore => None,
        ReplyMode::Success => Some(json!({
            "type": result_frame_type,
            "success": true,
        })),
        ReplyMode::Refuse => Some(json!({
            "type": result_frame_type,
            "success": false,
            "error": "refused",
        })),
    }
}

fn step_op(step: &Step) -> &'static str {
    match step {
        Step::Emit { .. } => "emit",
        Step::EmitLine { .. } => "emitLine",
        Step::EmitOversize { .. } => "emitOversize",
        Step::EmitStderr { .. } => "emitStderr",
        Step::EmitStderrBytes { .. } => "emitStderrBytes",
        Step::EmitChunks { .. } => "emitChunks",
        Step::EmitHostToolCall { .. } => "emitHostToolCall",
        Step::Delay { .. } => "delay",
        Step::Crash { .. } => "crash",
    }
}

fn execute_steps(
    stdout: &mut impl Write,
    stderr: &mut impl Write,
    steps: &[Step],
    observer: &mut Observer,
) -> Result<(), String> {
    for step in steps {
        observer.record_step(step_op(step));
        match step {
            Step::Emit { frame } => write_frame(stdout, frame)?,
            Step::EmitLine { line } => write_line(stdout, line)?,
            Step::EmitOversize { bytes } => {
                let line = oversize_line(*bytes)?;
                write_line(stdout, &line)?;
            }
            Step::EmitStderr { line } => write_stderr_line(stderr, line)?,
            Step::EmitStderrBytes { bytes } => {
                stderr
                    .write_all(bytes)
                    .and_then(|()| stderr.flush())
                    .map_err(|error| format!("write stderr: {error}"))?;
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
                observer.record_exited(*code);
                observer.persist()?;
                observer.append_history()?;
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

fn write_stderr_line(stderr: &mut impl Write, line: &str) -> Result<(), String> {
    stderr
        .write_all(line.as_bytes())
        .and_then(|()| stderr.write_all(b"\n"))
        .and_then(|()| stderr.flush())
        .map_err(|error| format!("write stderr: {error}"))
}

fn helper_depth(raw_args: &[OsString]) -> Option<u32> {
    let first = raw_args.first()?.to_string_lossy();
    if first != HELPER_FLAG {
        return None;
    }
    Some(
        raw_args
            .get(1)
            .and_then(|value| value.to_string_lossy().parse::<u32>().ok())
            .unwrap_or(1)
            .max(1),
    )
}

fn run_helper(depth: u32) -> ! {
    let children = if depth > 1 {
        spawn_descendant_chain(depth - 1).unwrap_or_default()
    } else {
        Vec::new()
    };
    let report = json!({"pid": std::process::id(), "children": children});
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "{report}");
    let _ = stdout.flush();
    drop(stdout);
    loop {
        thread::park();
    }
}

fn spawn_descendant_chain(depth: u32) -> Result<Vec<u32>, String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("failed to resolve stand-in executable: {error}"))?;
    let mut child = Command::new(exe)
        .arg(HELPER_FLAG)
        .arg(depth.max(1).to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("failed to spawn descendant: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "descendant stdout pipe is missing".to_string())?;
    let mut line = String::new();
    let report = BufReader::new(stdout)
        .read_line(&mut line)
        .map_err(|error| format!("failed to read descendant report: {error}"))
        .and_then(|_| {
            serde_json::from_str::<HelperReport>(line.trim())
                .map_err(|error| format!("invalid descendant report: {error}"))
        });
    match report {
        Ok(report) => {
            let mut pids = vec![report.pid];
            pids.extend(report.children);
            Ok(pids)
        }
        Err(error) => {
            let _ = child.kill();
            Err(error)
        }
    }
}

#[derive(Debug, Deserialize)]
struct HelperReport {
    pid: u32,
    #[serde(default)]
    children: Vec<u32>,
}

fn is_omp_launch(raw_args: &[OsString]) -> bool {
    raw_args.iter().any(|arg| {
        let arg = arg.to_string_lossy();
        arg == "--mode" || arg.starts_with("--mode=")
    })
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct ParsedFlags {
    mode: Option<String>,
    cwd: Option<String>,
    session_dir: Option<String>,
    system_prompt: Option<String>,
    model: Option<String>,
    thinking: Option<String>,
    approval_mode: Option<String>,
    config: Option<String>,
    tools: Option<String>,
    resume: Option<String>,
    no_ui: bool,
    no_extensions: bool,
    no_skills: bool,
    no_rules: bool,
    no_lsp: bool,
    no_pty: bool,
    no_tools: bool,
}

struct ParsedLaunch {
    argv: Vec<String>,
    flags: ParsedFlags,
    repeated_args: Vec<String>,
    unknown_args: Vec<String>,
}

fn parse_launch_args(raw_args: &[OsString]) -> Result<ParsedLaunch, String> {
    let argv: Vec<String> = raw_args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut flags = ParsedFlags::default();
    let mut repeated_args = Vec::new();
    let mut unknown_args = Vec::new();
    let mut index = 0;
    while index < argv.len() {
        let token = argv[index].clone();
        if token == "--" {
            unknown_args.extend(argv[index + 1..].iter().cloned());
            break;
        }
        let (name, inline_value) = match token.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (token.as_str(), None),
        };
        let start = index;
        match name {
            "--mode" => {
                let value = take_value(name, inline_value, &argv, &mut index)?;
                record_value(
                    &mut flags.mode,
                    &argv[start..=index],
                    value,
                    &mut repeated_args,
                );
            }
            "--cwd" => {
                let value = take_value(name, inline_value, &argv, &mut index)?;
                record_value(
                    &mut flags.cwd,
                    &argv[start..=index],
                    value,
                    &mut repeated_args,
                );
            }
            "--session-dir" => {
                let value = take_value(name, inline_value, &argv, &mut index)?;
                record_value(
                    &mut flags.session_dir,
                    &argv[start..=index],
                    value,
                    &mut repeated_args,
                );
            }
            "--system-prompt" => {
                let value = take_value(name, inline_value, &argv, &mut index)?;
                record_value(
                    &mut flags.system_prompt,
                    &argv[start..=index],
                    value,
                    &mut repeated_args,
                );
            }
            "--model" => {
                let value = take_value(name, inline_value, &argv, &mut index)?;
                record_value(
                    &mut flags.model,
                    &argv[start..=index],
                    value,
                    &mut repeated_args,
                );
            }
            "--thinking" => {
                let value = take_value(name, inline_value, &argv, &mut index)?;
                record_value(
                    &mut flags.thinking,
                    &argv[start..=index],
                    value,
                    &mut repeated_args,
                );
            }
            "--approval-mode" => {
                let value = take_value(name, inline_value, &argv, &mut index)?;
                record_value(
                    &mut flags.approval_mode,
                    &argv[start..=index],
                    value,
                    &mut repeated_args,
                );
            }
            "--config" => {
                let value = take_value(name, inline_value, &argv, &mut index)?;
                record_value(
                    &mut flags.config,
                    &argv[start..=index],
                    value,
                    &mut repeated_args,
                );
            }
            "--tools" => {
                let value = take_value(name, inline_value, &argv, &mut index)?;
                record_value(
                    &mut flags.tools,
                    &argv[start..=index],
                    value,
                    &mut repeated_args,
                );
            }
            "--resume" => {
                let value = take_value(name, inline_value, &argv, &mut index)?;
                record_value(
                    &mut flags.resume,
                    &argv[start..=index],
                    value,
                    &mut repeated_args,
                );
            }
            "--no-ui" => record_bool_flag(
                name,
                inline_value,
                &mut flags.no_ui,
                &token,
                &mut repeated_args,
            )?,
            "--no-extensions" => record_bool_flag(
                name,
                inline_value,
                &mut flags.no_extensions,
                &token,
                &mut repeated_args,
            )?,
            "--no-skills" => record_bool_flag(
                name,
                inline_value,
                &mut flags.no_skills,
                &token,
                &mut repeated_args,
            )?,
            "--no-rules" => record_bool_flag(
                name,
                inline_value,
                &mut flags.no_rules,
                &token,
                &mut repeated_args,
            )?,
            "--no-lsp" => record_bool_flag(
                name,
                inline_value,
                &mut flags.no_lsp,
                &token,
                &mut repeated_args,
            )?,
            "--no-pty" => record_bool_flag(
                name,
                inline_value,
                &mut flags.no_pty,
                &token,
                &mut repeated_args,
            )?,
            "--no-tools" => record_bool_flag(
                name,
                inline_value,
                &mut flags.no_tools,
                &token,
                &mut repeated_args,
            )?,
            _ => unknown_args.push(token.clone()),
        }
        index += 1;
    }
    Ok(ParsedLaunch {
        argv,
        flags,
        repeated_args,
        unknown_args,
    })
}

fn take_value(
    name: &str,
    inline: Option<String>,
    argv: &[String],
    index: &mut usize,
) -> Result<String, String> {
    if let Some(value) = inline {
        return Ok(value);
    }
    let next = argv
        .get(*index + 1)
        .ok_or_else(|| format!("missing value for {name}"))?;
    if next.starts_with("--") {
        return Err(format!("missing value for {name}"));
    }
    *index += 1;
    Ok(next.clone())
}

fn record_value(
    slot: &mut Option<String>,
    tokens: &[String],
    value: String,
    repeated_args: &mut Vec<String>,
) {
    if slot.is_some() {
        repeated_args.extend(tokens.iter().cloned());
    } else {
        *slot = Some(value);
    }
}

fn record_bool_flag(
    name: &str,
    inline: Option<String>,
    slot: &mut bool,
    raw_token: &str,
    repeated_args: &mut Vec<String>,
) -> Result<(), String> {
    if inline.is_some() {
        return Err(format!("unexpected value for {name}"));
    }
    if *slot {
        repeated_args.push(raw_token.to_string());
    } else {
        *slot = true;
    }
    Ok(())
}

fn resolve_home(flags: &ParsedFlags) -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(home));
    }
    let system_prompt = flags.system_prompt.as_deref()?;
    let parent = Path::new(system_prompt).parent()?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    if parent.is_absolute() {
        Some(parent.to_path_buf())
    } else {
        std::env::current_dir().ok().map(|cwd| cwd.join(parent))
    }
}

fn resolve_observation_path(home: Option<&Path>, configured: Option<&str>) -> Option<PathBuf> {
    match configured {
        Some(value) if Path::new(value).is_absolute() => Some(PathBuf::from(value)),
        Some(value) => home.map(|home| home.join(value)),
        None => home.map(|home| home.join(OMP_OBSERVATION_FILE)),
    }
}

fn resolve_history_path(home: Option<&Path>, configured: Option<&str>) -> Option<PathBuf> {
    let configured = configured?;
    let path = Path::new(configured);
    if path.is_absolute() {
        Some(path.to_path_buf())
    } else if let Some(home) = home {
        Some(home.join(path))
    } else {
        std::env::current_dir().ok().map(|cwd| cwd.join(path))
    }
}

struct NativeSession {
    file: String,
    id: String,
}

fn write_home_log() -> Result<(), String> {
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "HOME is unset for home log write".to_string())?;
    let dir = PathBuf::from(home).join(".omp").join("logs");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&dir)
        .map_err(|error| format!("failed to create home log dir {}: {error}", dir.display()))?;
    let path = dir.join("omp.log");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|error| format!("failed to open home log {}: {error}", path.display()))?;
    file.write_all(b"tessik-standin-omp-log\n")
        .and_then(|()| file.flush())
        .map_err(|error| format!("failed to write home log {}: {error}", path.display()))
}

fn prepare_native_session(flags: &ParsedFlags) -> Result<Option<NativeSession>, String> {
    let Some(session_dir) = flags.session_dir.as_deref() else {
        return Ok(None);
    };
    if let Some(resume) = flags.resume.as_deref() {
        let id = resume_session_id(Path::new(resume));
        return Ok(Some(NativeSession {
            file: resume.to_string(),
            id,
        }));
    }
    let dir = Path::new(session_dir);
    fs::create_dir_all(dir)
        .map_err(|error| format!("failed to create session dir {}: {error}", dir.display()))?;
    let cwd = match flags.cwd.as_deref() {
        Some(cwd) => cwd.to_string(),
        None => std::env::current_dir()
            .map(|cwd| cwd.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
    let mut index: u64 = 1;
    loop {
        let filename = format!("native-{index}.jsonl");
        let path = dir.join(&filename);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(mut file) => {
                let id = format!("standin-native-{index}");
                let header = json!({
                    "type": "session",
                    "id": id,
                    "cwd": cwd,
                });
                let line = serde_json::to_string(&header)
                    .map_err(|error| format!("serialize session header: {error}"))?;
                file.write_all(line.as_bytes())
                    .and_then(|()| file.write_all(b"\n"))
                    .and_then(|()| file.flush())
                    .map_err(|error| {
                        format!(
                            "failed to write native session file {}: {error}",
                            path.display()
                        )
                    })?;
                let absolute = if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir()
                        .map(|cwd| cwd.join(&path))
                        .unwrap_or(path)
                };
                return Ok(Some(NativeSession {
                    file: absolute.to_string_lossy().into_owned(),
                    id,
                }));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => index += 1,
            Err(error) => {
                return Err(format!(
                    "failed to create native session file {}: {error}",
                    path.display()
                ));
            }
        }
    }
}

fn resume_session_id(path: &Path) -> String {
    if let Ok(bytes) = fs::read(path)
        && let Some(line) = bytes.split(|byte| *byte == b'\n').next()
        && let Ok(Value::Object(object)) = serde_json::from_slice::<Value>(line)
        && let Some(id) = object
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
    {
        return id.to_string();
    }
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "resume".to_string())
}

#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Lifecycle {
    started: Option<TimedEvent>,
    ready: Option<TimedEvent>,
    steps: Vec<StepEvent>,
    control_commands: Vec<ControlCommandEvent>,
    host_tool_results: Vec<Value>,
    stdin_closed: Option<TimedEvent>,
    exited: Option<ExitEvent>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TimedEvent {
    seq: u64,
    at_ms: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StepEvent {
    seq: u64,
    at_ms: u64,
    op: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ControlCommandEvent {
    seq: u64,
    at_ms: u64,
    #[serde(rename = "type")]
    command_type: String,
    id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    images: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    streaming_behavior: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_instructions: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    level: Option<Value>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExitEvent {
    seq: u64,
    at_ms: u64,
    code: i32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ObservedPath {
    name: String,
    path: String,
    mode: Option<String>,
    is_file: bool,
    is_dir: bool,
    exists: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Observation {
    pid: u32,
    argv: Vec<String>,
    cwd: Option<String>,
    env_keys: Vec<String>,
    env_values: BTreeMap<String, String>,
    env_key_hashes: BTreeMap<String, String>,
    flags: ParsedFlags,
    repeated_args: Vec<String>,
    unknown_args: Vec<String>,
    observed_paths: Vec<ObservedPath>,
    descendant_pids: Vec<u32>,
    lifecycle: Lifecycle,
}

struct Observer {
    path: Option<PathBuf>,
    history_path: Option<PathBuf>,
    observation: Option<Observation>,
    next_seq: u64,
    home: Option<PathBuf>,
    flags: ParsedFlags,
    observe_configs: Vec<ObservePathConfig>,
}

impl Observer {
    /// Legacy positional/env scenarios stay observation-free unless they opt in
    /// with `observationPath`, preserving prior behavior for existing tests.
    fn new_legacy(raw_args: &[OsString], scenario: &Scenario) -> Self {
        let path = scenario.observation_path.as_deref().and_then(|configured| {
            let configured = Path::new(configured);
            if configured.is_absolute() {
                Some(configured.to_path_buf())
            } else {
                std::env::current_dir().ok().map(|cwd| cwd.join(configured))
            }
        });
        let history_path = resolve_history_path(None, scenario.observation_history_path.as_deref());
        let argv: Vec<String> = raw_args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let observation = (path.is_some() || history_path.is_some()).then(|| {
            let (env_keys, env_values, env_key_hashes) = snapshot_env();
            Observation {
                pid: std::process::id(),
                argv,
                cwd: std::env::current_dir()
                    .ok()
                    .map(|path| path.to_string_lossy().into_owned()),
                env_keys,
                env_values,
                env_key_hashes,
                flags: ParsedFlags::default(),
                repeated_args: Vec::new(),
                unknown_args: Vec::new(),
                observed_paths: Vec::new(),
                descendant_pids: Vec::new(),
                lifecycle: Lifecycle::default(),
            }
        });
        Self {
            path,
            history_path,
            observation,
            next_seq: 0,
            home: None,
            flags: ParsedFlags::default(),
            observe_configs: scenario.observe_paths.clone(),
        }
    }

    fn new_omp(parsed: ParsedLaunch, home: Option<PathBuf>, scenario: &Scenario) -> Self {
        let path = resolve_observation_path(home.as_deref(), scenario.observation_path.as_deref());
        let history_path = resolve_history_path(
            home.as_deref(),
            scenario.observation_history_path.as_deref(),
        );
        let observation = (path.is_some() || history_path.is_some()).then(|| {
            let (env_keys, env_values, env_key_hashes) = snapshot_env();
            Observation {
                pid: std::process::id(),
                argv: parsed.argv.clone(),
                cwd: std::env::current_dir()
                    .ok()
                    .map(|path| path.to_string_lossy().into_owned()),
                env_keys,
                env_values,
                env_key_hashes,
                flags: parsed.flags.clone(),
                repeated_args: parsed.repeated_args.clone(),
                unknown_args: parsed.unknown_args.clone(),
                observed_paths: Vec::new(),
                descendant_pids: Vec::new(),
                lifecycle: Lifecycle::default(),
            }
        });
        Self {
            path,
            history_path,
            observation,
            next_seq: 0,
            home,
            flags: parsed.flags,
            observe_configs: scenario.observe_paths.clone(),
        }
    }

    fn alloc_seq(&mut self) -> Option<u64> {
        if self.observation.is_some() {
            self.next_seq += 1;
            Some(self.next_seq)
        } else {
            None
        }
    }

    fn record_started(&mut self) {
        let Some(seq) = self.alloc_seq() else {
            return;
        };
        if let Some(observation) = self.observation.as_mut() {
            observation.lifecycle.started = Some(TimedEvent {
                seq,
                at_ms: now_ms(),
            });
        }
    }

    fn record_ready(&mut self) {
        let Some(seq) = self.alloc_seq() else {
            return;
        };
        if let Some(observation) = self.observation.as_mut() {
            observation.lifecycle.ready = Some(TimedEvent {
                seq,
                at_ms: now_ms(),
            });
        }
    }

    fn record_step(&mut self, op: &str) {
        let Some(seq) = self.alloc_seq() else {
            return;
        };
        if let Some(observation) = self.observation.as_mut() {
            observation.lifecycle.steps.push(StepEvent {
                seq,
                at_ms: now_ms(),
                op: op.to_string(),
            });
        }
    }

    fn record_control_command(&mut self, command_type: &str, id: Option<Value>, command: &Value) {
        let Some(seq) = self.alloc_seq() else {
            return;
        };
        if let Some(observation) = self.observation.as_mut() {
            let tools = if command_type == SET_HOST_TOOLS_FRAME_TYPE {
                command.get("tools").cloned()
            } else {
                None
            };
            let field = |name: &str| command.get(name).cloned();
            observation
                .lifecycle
                .control_commands
                .push(ControlCommandEvent {
                    seq,
                    at_ms: now_ms(),
                    command_type: command_type.to_string(),
                    id,
                    tools,
                    message: field("message"),
                    images: field("images"),
                    streaming_behavior: field("streamingBehavior"),
                    custom_instructions: field("customInstructions"),
                    provider: field("provider"),
                    model_id: field("modelId"),
                    level: field("level"),
                });
        }
    }

    fn record_host_tool_result(&mut self, frame: Value) {
        if let Some(observation) = self.observation.as_mut() {
            observation.lifecycle.host_tool_results.push(frame);
        }
    }

    fn record_stdin_closed(&mut self) {
        let Some(seq) = self.alloc_seq() else {
            return;
        };
        if let Some(observation) = self.observation.as_mut() {
            observation.lifecycle.stdin_closed = Some(TimedEvent {
                seq,
                at_ms: now_ms(),
            });
        }
    }

    fn record_exited(&mut self, code: i32) {
        let Some(seq) = self.alloc_seq() else {
            return;
        };
        if let Some(observation) = self.observation.as_mut() {
            observation.lifecycle.exited = Some(ExitEvent {
                seq,
                at_ms: now_ms(),
                code,
            });
        }
    }

    fn extend_descendant_pids(&mut self, pids: Vec<u32>) {
        if let Some(observation) = self.observation.as_mut() {
            observation.descendant_pids.extend(pids);
        }
    }

    fn persist(&mut self) -> Result<(), String> {
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        let observed_paths =
            collect_observed_paths(self.home.as_deref(), &self.flags, &self.observe_configs);
        let Some(observation) = self.observation.as_mut() else {
            return Ok(());
        };
        observation.observed_paths = observed_paths;
        let bytes = serde_json::to_vec_pretty(observation)
            .map_err(|error| format!("serialize observation: {error}"))?;
        write_observation_file(path, &bytes)
    }

    fn append_history(&mut self) -> Result<(), String> {
        let Some(path) = self.history_path.clone() else {
            return Ok(());
        };
        let observed_paths =
            collect_observed_paths(self.home.as_deref(), &self.flags, &self.observe_configs);
        let Some(observation) = self.observation.as_mut() else {
            return Ok(());
        };
        observation.observed_paths = observed_paths;
        let mut bytes = serde_json::to_vec(observation)
            .map_err(|error| format!("serialize observation history: {error}"))?;
        bytes.push(b'\n');
        let mut options = fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path).map_err(|error| {
            format!(
                "failed to open observation history {}: {error}",
                path.display()
            )
        })?;
        file.write_all(&bytes)
            .and_then(|()| file.flush())
            .map_err(|error| {
                format!(
                    "failed to append observation history {}: {error}",
                    path.display()
                )
            })
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn snapshot_env() -> (
    Vec<String>,
    BTreeMap<String, String>,
    BTreeMap<String, String>,
) {
    let mut keys = Vec::new();
    let mut values = BTreeMap::new();
    let mut hashes = BTreeMap::new();
    for (key, value) in std::env::vars_os() {
        let key = key.to_string_lossy().into_owned();
        keys.push(key.clone());
        if is_observed_env_value(&key) {
            values.insert(key.clone(), value.to_string_lossy().into_owned());
        }
        if is_provider_key_var(&key) {
            hashes.insert(key, sha256_hex(value.as_encoded_bytes()));
        }
    }
    keys.sort();
    (keys, values, hashes)
}

fn is_observed_env_value(name: &str) -> bool {
    if looks_secret_env_name(name) {
        return false;
    }
    matches!(
        name,
        "HOME" | "PI_CODING_AGENT_DIR" | "PI_CONFIG_DIR" | "PATH" | "LANG" | "TMPDIR"
    ) || name.starts_with("LC_")
}

fn looks_secret_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    ["KEY", "TOKEN", "SECRET", "PASSWORD", "CREDENTIAL"]
        .iter()
        .any(|marker| upper.contains(marker))
}

fn is_provider_key_var(name: &str) -> bool {
    matches!(
        name,
        "DEEPSEEK_API_KEY" | "ZAI_API_KEY" | "OPENAI_API_KEY" | "ANTHROPIC_API_KEY"
    ) || name.ends_with("_API_KEY")
}

fn collect_observed_paths(
    home: Option<&Path>,
    flags: &ParsedFlags,
    configs: &[ObservePathConfig],
) -> Vec<ObservedPath> {
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    if let Some(home) = home {
        entries.push(("home".to_string(), home.to_path_buf()));
    }
    if let Some(system_prompt) = &flags.system_prompt {
        entries.push(("systemPrompt".to_string(), PathBuf::from(system_prompt)));
    }
    if let Some(session_dir) = &flags.session_dir {
        entries.push(("sessionDir".to_string(), PathBuf::from(session_dir)));
    }
    for config in configs {
        if entries.iter().any(|(name, _)| name == &config.name) {
            continue;
        }
        let configured = Path::new(&config.path);
        let resolved = if configured.is_absolute() {
            configured.to_path_buf()
        } else if let Some(home) = home {
            home.join(configured)
        } else {
            configured.to_path_buf()
        };
        entries.push((config.name.clone(), resolved));
    }
    entries
        .into_iter()
        .map(|(name, path)| observe_path(name, path))
        .collect()
}

fn observe_path(name: String, path: PathBuf) -> ObservedPath {
    let metadata = fs::metadata(&path).ok();
    let exists = metadata.is_some();
    let is_file = metadata.as_ref().is_some_and(|metadata| metadata.is_file());
    let is_dir = metadata.as_ref().is_some_and(|metadata| metadata.is_dir());
    #[cfg(unix)]
    let mode = metadata.as_ref().map(|metadata| {
        use std::os::unix::fs::PermissionsExt;

        format!("{:04o}", metadata.permissions().mode() & 0o7777)
    });
    #[cfg(not(unix))]
    let mode: Option<String> = None;
    ObservedPath {
        name,
        path: path.to_string_lossy().into_owned(),
        mode,
        is_file,
        is_dir,
        exists,
    }
}

fn write_observation_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = temp_observation_path(path);
    let result = (|| -> io::Result<()> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;

            options.mode(0o600);
        }
        {
            let mut file = options.open(&tmp)?;
            file.write_all(bytes)?;
            file.flush()?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        }
        #[cfg(not(unix))]
        {
            let _ = fs::remove_file(path);
        }
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|error| format!("failed to write observation {}: {error}", path.display()))
}

fn temp_observation_path(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "observation.json".to_string());
    path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()))
}
