//! Acceptance tests for the opt-in pinned-binary OMP contract probe and
//! loopback `auth: none` OpenAI-compatible stub provider.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::{Value, json};
use tessik_agent::omp::{
    CONTRACT_PROBE_DEFAULT_MODEL_IDS, CONTRACT_PROBE_PROMPT, CONTRACT_PROBE_STEER_MESSAGE,
    ContractProbeOutputError, LoopbackStubProvider, StubProviderError,
    serialize_contract_probe_report, verify_contract_probe_output,
};

fn post_chat(provider: &LoopbackStubProvider, body: &str) -> TcpStream {
    let mut stream = TcpStream::connect(provider.bind_addr()).expect("connect stub");
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("read timeout");
    let request = format!(
        "POST /v1/chat/completions HTTP/1.1\r\n\
         Host: {}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n{}",
        provider.bind_addr(),
        body.len(),
        body
    );
    stream.write_all(request.as_bytes()).expect("write request");
    stream.flush().expect("flush request");
    stream
}

fn read_available(stream: &mut TcpStream, buffer: &mut String) -> bool {
    let mut bytes = [0_u8; 1024];
    match stream.read(&mut bytes) {
        Ok(0) => false,
        Ok(read) => {
            buffer.push_str(&String::from_utf8_lossy(&bytes[..read]));
            true
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            false
        }
        Err(error) => panic!("read stub response: {error}"),
    }
}

fn valid_report_json() -> Value {
    json!({
        "manifestSha256": "a".repeat(64),
        "ompVersion": "18.12.6",
        "protocol": 2,
        "capabilities": {"nativeMidTurnSteering": true},
        "verifiedDefaultModels": CONTRACT_PROBE_DEFAULT_MODEL_IDS,
        "events": [
            {
                "type": "user_message",
                "content": {
                    "messageId": "u1",
                    "text": CONTRACT_PROBE_PROMPT,
                    "steering": false,
                },
            },
            {
                "type": "assistant_delta",
                "content": {"messageId": "a1", "delta": "ok"},
            },
            {
                "type": "steering_updated",
                "content": {
                    "queuedSteering": 1,
                    "queuedFollowUp": 0,
                    "liveSteered": 0,
                },
            },
            {
                "type": "assistant_message",
                "content": {
                    "messageId": "a1",
                    "blocks": [{"type": "text", "content": {"text": "ok"}}],
                    "stopReason": "stop",
                },
            },
            {
                "type": "user_message",
                "content": {
                    "messageId": "u2",
                    "text": CONTRACT_PROBE_STEER_MESSAGE,
                    "steering": true,
                },
            },
            {
                "type": "assistant_message",
                "content": {
                    "messageId": "a2",
                    "blocks": [{"type": "text", "content": {"text": "steered"}}],
                    "stopReason": "stop",
                },
            },
        ],
    })
}

#[test]
fn contract_probe_output_verifier_accepts_valid_report_and_round_trips_deterministically() {
    let raw = serde_json::to_string(&valid_report_json()).expect("serialize fixture");
    let report = verify_contract_probe_output(&raw).expect("valid report accepted");
    assert_eq!(report.omp_version, "18.12.6");
    assert_eq!(report.protocol, 2);
    assert!(report.capabilities.native_mid_turn_steering);
    assert_eq!(
        report.verified_default_models,
        CONTRACT_PROBE_DEFAULT_MODEL_IDS
            .iter()
            .map(|id| (*id).to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(report.events.len(), 6);

    let serialized = serialize_contract_probe_report(&report).expect("serialize report");
    let reserialized = serialize_contract_probe_report(&report).expect("serialize report again");
    assert_eq!(serialized, reserialized);
    assert_eq!(
        verify_contract_probe_output(&serialized).expect("round-trip report"),
        report
    );
}

#[test]
fn contract_probe_output_verifier_rejects_malformed_unknown_missing_and_inconsistent() {
    let raw = serde_json::to_string(&valid_report_json()).expect("serialize fixture");

    let error = verify_contract_probe_output("{").expect_err("truncated JSON");
    assert!(matches!(
        error,
        ContractProbeOutputError::MalformedJson { .. }
    ));

    let mut unknown = valid_report_json();
    unknown["unexpected"] = json!(true);
    assert_eq!(
        verify_contract_probe_output(&unknown.to_string()),
        Err(ContractProbeOutputError::InvalidReport)
    );

    let mut missing = valid_report_json();
    missing
        .as_object_mut()
        .expect("object")
        .remove("events")
        .expect("events field");
    assert_eq!(
        verify_contract_probe_output(&missing.to_string()),
        Err(ContractProbeOutputError::InvalidReport)
    );

    let mut bad_event = valid_report_json();
    bad_event["events"][1]["type"] = json!("raw_omp_frame");
    assert_eq!(
        verify_contract_probe_output(&bad_event.to_string()),
        Err(ContractProbeOutputError::InvalidReport)
    );

    let mut bad_protocol = valid_report_json();
    bad_protocol["protocol"] = json!(1);
    assert_eq!(
        verify_contract_probe_output(&bad_protocol.to_string()),
        Err(ContractProbeOutputError::UnsupportedProtocol {
            expected: 2,
            actual: 1,
        })
    );

    let mut empty_version = valid_report_json();
    empty_version["ompVersion"] = json!(" ");
    assert_eq!(
        verify_contract_probe_output(&empty_version.to_string()),
        Err(ContractProbeOutputError::EmptyOmpVersion)
    );

    for bad_sha in ["A".repeat(64), "abc".to_string(), "z".repeat(64)] {
        let mut bad_manifest = valid_report_json();
        bad_manifest["manifestSha256"] = json!(bad_sha);
        assert_eq!(
            verify_contract_probe_output(&bad_manifest.to_string()),
            Err(ContractProbeOutputError::InvalidManifestSha256)
        );
    }

    let mut missing_model = valid_report_json();
    missing_model["verifiedDefaultModels"] = json!(["deepseek/deepseek-v4-flash"]);
    assert_eq!(
        verify_contract_probe_output(&missing_model.to_string()),
        Err(ContractProbeOutputError::InvalidDefaultModels)
    );

    let mut missing_steering_evidence = valid_report_json();
    missing_steering_evidence["events"]
        .as_array_mut()
        .expect("events")
        .retain(|event| event["type"] != "steering_updated");
    assert_eq!(
        verify_contract_probe_output(&missing_steering_evidence.to_string()),
        Err(ContractProbeOutputError::MissingRequiredEvent(
            "steering_updated"
        ))
    );

    let mut missing_steered_message = valid_report_json();
    missing_steered_message["events"]
        .as_array_mut()
        .expect("events")
        .retain(|event| !(event["type"] == "user_message" && event["content"]["steering"] == true));
    assert_eq!(
        verify_contract_probe_output(&missing_steered_message.to_string()),
        Err(ContractProbeOutputError::MissingRequiredEvent(
            "steering_user_message"
        ))
    );

    let mut tampered_steer_text = valid_report_json();
    tampered_steer_text["events"][4]["content"]["text"] = json!("tampered");
    assert_eq!(
        verify_contract_probe_output(&tampered_steer_text.to_string()),
        Err(ContractProbeOutputError::MissingRequiredEvent(
            "steering_user_message"
        ))
    );

    let mut no_assistant_after_steer = valid_report_json();
    no_assistant_after_steer["events"]
        .as_array_mut()
        .expect("events")
        .pop();
    assert_eq!(
        verify_contract_probe_output(&no_assistant_after_steer.to_string()),
        Err(ContractProbeOutputError::InconsistentSteeringEvidence)
    );

    let mut capability_false = valid_report_json();
    capability_false["capabilities"]["nativeMidTurnSteering"] = json!(false);
    assert_eq!(
        verify_contract_probe_output(&capability_false.to_string()),
        Err(ContractProbeOutputError::InconsistentSteeringEvidence)
    );

    let mut no_prompt = valid_report_json();
    no_prompt["events"][0]["content"]["text"] = json!("other");
    assert_eq!(
        verify_contract_probe_output(&no_prompt.to_string()),
        Err(ContractProbeOutputError::MissingRequiredEvent(
            "user_message"
        ))
    );

    let mut no_assistant = valid_report_json();
    no_assistant["events"]
        .as_array_mut()
        .expect("events")
        .retain(|event| event["type"] != "assistant_message");
    assert_eq!(
        verify_contract_probe_output(&no_assistant.to_string()),
        Err(ContractProbeOutputError::MissingRequiredEvent(
            "assistant_message"
        ))
    );

    assert!(verify_contract_probe_output(&raw).is_ok());
}

#[test]
fn loopback_stub_serves_keyless_sse_and_holds_first_stream_until_released() {
    let mut provider = LoopbackStubProvider::start().expect("start stub");
    assert!(provider.base_url().starts_with("http://127.0.0.1:"));
    assert!(provider.v1_base_url().ends_with("/v1"));

    let body = r#"{"model":"deepseek-v4-flash","stream":true,"messages":[{"role":"user","content":"hello"}]}"#;
    let mut first = post_chat(&provider, body);

    let mut response = String::new();
    let mut saw_initial = false;
    for _ in 0..8 {
        let progressed = read_available(&mut first, &mut response);
        if response.contains("\"content\":\"ok\"") {
            saw_initial = true;
        }
        if !progressed && saw_initial {
            break;
        }
    }
    assert!(
        response.starts_with("HTTP/1.1 200 OK"),
        "headers: {response}"
    );
    assert!(
        response.contains("Content-Type: text/event-stream"),
        "content type: {response}"
    );
    assert!(saw_initial, "initial SSE delta missing: {response}");
    assert!(
        !response.contains("[DONE]"),
        "held stream must not finish before release: {response}"
    );

    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/chat/completions");
    assert_eq!(requests[0].model.as_deref(), Some("deepseek-v4-flash"));
    assert!(requests[0].stream_requested);
    assert!(
        !requests[0].authorization_present,
        "auth:none stub must not require Authorization"
    );
    assert!(!requests[0].has_steering_message);

    provider.release_first_stream();
    let mut finished = false;
    for _ in 0..16 {
        if !read_available(&mut first, &mut response) {
            if response.contains("[DONE]") {
                finished = true;
                break;
            }
            continue;
        }
        if response.contains("[DONE]") {
            finished = true;
            break;
        }
    }
    assert!(finished, "released SSE stream never completed: {response}");
    assert!(response.contains("\"finish_reason\":\"stop\""));
    assert!(response.contains("\"usage\""));

    let steered = r#"{"model":"deepseek-v4-flash","stream":true,"messages":[{"role":"user","content":"hello"},{"role":"user","content":"steer","steering":true}]}"#;
    let mut second = post_chat(&provider, steered);
    let mut second_response = String::new();
    for _ in 0..16 {
        if !read_available(&mut second, &mut second_response) && !second_response.contains("[DONE]")
        {
            continue;
        }
        if second_response.contains("[DONE]") {
            break;
        }
    }
    assert!(
        second_response.contains("[DONE]"),
        "second request must complete without a hold: {second_response}"
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1].has_steering_message,
        "steering flag in request body must be observed"
    );

    let mut rejected = TcpStream::connect(provider.bind_addr()).expect("connect stub");
    rejected
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("read timeout");
    rejected
        .write_all(b"GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .expect("write rejected request");
    let mut rejected_response = String::new();
    for _ in 0..8 {
        if !read_available(&mut rejected, &mut rejected_response)
            && !rejected_response.contains("404")
        {
            continue;
        }
        if rejected_response.contains("404") {
            break;
        }
    }
    assert!(
        rejected_response.starts_with("HTTP/1.1 404"),
        "non-chat path must be refused: {rejected_response}"
    );

    assert_eq!(
        provider
            .wait_for_requests(3, Duration::from_millis(50))
            .expect_err("only successful POST requests are recorded"),
        StubProviderError::RequestTimeout
    );
    provider.stop().expect("stop stub");
}

#[cfg(unix)]
mod unix {
    use super::*;

    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex, MutexGuard};

    use tempfile::TempDir;
    use tessik_agent::omp::{
        ContractProbeError, ContractProbeOutcome, ContractProbeRequest, ContractProbeSkipReason,
        ContractProbeSteeringError, LoadedOmpManifest, OmpBinaryError, SUPPORTED_TARGETS,
        current_target, load_manifest_bytes, run_contract_probe, sha256_hex,
    };
    use tessik_agent::rpc::error::{CommandKind, RpcFailure};
    use tessik_agent::rpc::limits::RpcLimits;
    use tessik_contract::SessionEvent;

    const STANDIN_PATH: &str = env!("CARGO_BIN_EXE_tessik-omp-standin");
    const OMP_VERSION: &str = "18.12.6";
    const SENTINEL_KEY: &str = "sk-contract-probe-sentinel-never-reach-child-5f2a";
    const RUNTIME_INJECTED_ENV_KEYS: &[&str] = &[
        "__LLVM_PROFILE_RT_INIT_ONCE",
        "__CF_USER_TEXT_ENCODING",
        "SHLVL",
        "PWD",
    ];

    static CONTRACT_EXEC_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    fn exec_lock() -> MutexGuard<'static, ()> {
        CONTRACT_EXEC_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set mode");
    }

    fn shell_quote(path: &Path) -> String {
        let raw = path.to_string_lossy();
        format!("'{}'", raw.replace('\'', "'\\''"))
    }

    fn emit(frame: Value) -> Value {
        json!({"op": "emit", "frame": frame})
    }

    fn prompt_frames() -> Vec<Value> {
        vec![
            emit(json!({"type": "agent_start"})),
            emit(json!({
                "type": "message_end",
                "messageId": "probe-u1",
                "message": {
                    "role": "user",
                    "content": [{"type": "text", "text": CONTRACT_PROBE_PROMPT}],
                    "steering": false,
                },
            })),
            emit(json!({
                "type": "message_update",
                "messageId": "probe-a1",
                "assistantMessageEvent": {
                    "type": "text_delta",
                    "delta": "ok",
                    "contentIndex": 0,
                },
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "ok"}],
                },
            })),
        ]
    }

    fn success_scenario() -> Value {
        json!({
            "genericResponses": true,
            "getState": {
                "statefulTools": true,
                "builtinTools": [],
                "model": {"provider": "deepseek", "id": "deepseek-v4-flash"},
            },
            "steer": {"reply": "success"},
            "onCommand": {
                "prompt": prompt_frames(),
                "steer": [
                    emit(json!({
                        "type": "queue_update",
                        "steering": [CONTRACT_PROBE_STEER_MESSAGE],
                        "followUp": [],
                        "liveSteered": 0,
                    })),
                    emit(json!({
                        "type": "message_end",
                        "messageId": "probe-a1",
                        "message": {
                            "role": "assistant",
                            "stopReason": "stop",
                            "content": [{"type": "text", "text": "ok"}],
                        },
                    })),
                    emit(json!({
                        "type": "turn_end",
                        "message": {
                            "role": "assistant",
                            "stopReason": "stop",
                            "content": [{"type": "text", "text": "ok"}],
                        },
                        "toolResults": [],
                    })),
                    emit(json!({
                        "type": "message_end",
                        "messageId": "probe-u2",
                        "message": {
                            "role": "user",
                            "content": [{"type": "text", "text": CONTRACT_PROBE_STEER_MESSAGE}],
                            "steering": true,
                        },
                    })),
                    emit(json!({
                        "type": "message_update",
                        "messageId": "probe-a2",
                        "assistantMessageEvent": {
                            "type": "text_delta",
                            "delta": "steered",
                            "contentIndex": 0,
                        },
                        "message": {
                            "role": "assistant",
                            "content": [{"type": "text", "text": "steered"}],
                        },
                    })),
                    emit(json!({
                        "type": "message_end",
                        "messageId": "probe-a2",
                        "message": {
                            "role": "assistant",
                            "stopReason": "stop",
                            "content": [{"type": "text", "text": "steered"}],
                        },
                    })),
                    emit(json!({
                        "type": "prompt_result",
                        "status": "completed",
                        "sessionSettled": true,
                    })),
                ],
            },
        })
    }

    fn no_injection_scenario(steer_reply: &str) -> Value {
        json!({
            "getState": {
                "statefulTools": true,
                "builtinTools": [],
                "model": {"provider": "deepseek", "id": "deepseek-v4-flash"},
            },
            "steer": {"reply": steer_reply},
            "onCommand": {
                "prompt": prompt_frames(),
                "steer": [
                    emit(json!({
                        "type": "message_end",
                        "messageId": "probe-a1",
                        "message": {
                            "role": "assistant",
                            "stopReason": "stop",
                            "content": [{"type": "text", "text": "ok"}],
                        },
                    })),
                    emit(json!({
                        "type": "prompt_result",
                        "status": "completed",
                        "sessionSettled": true,
                    })),
                ],
            },
        })
    }

    fn steer_timeout_scenario() -> Value {
        json!({
            "getState": {
                "statefulTools": true,
                "builtinTools": [],
                "model": {"provider": "deepseek", "id": "deepseek-v4-flash"},
            },
            "steer": {"reply": "ignore"},
            "onCommand": {
                "prompt": prompt_frames(),
            },
        })
    }

    struct ContractFixture {
        _dir: TempDir,
        tessik_home: PathBuf,
        hub_exe: PathBuf,
        wrapper_path: PathBuf,
        observation_path: PathBuf,
        spawn_log: PathBuf,
        loaded: LoadedOmpManifest,
        ambient: BTreeMap<OsString, OsString>,
    }

    impl ContractFixture {
        fn new(scenario: Value) -> Self {
            Self::with_version(scenario, OMP_VERSION)
        }

        fn with_version(mut scenario: Value, wrapper_version: &str) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path().to_path_buf();
            let tessik_home = root.join("tessik-state");
            let bin_dir = root.join("bin");
            fs::create_dir_all(&bin_dir).expect("bin dir");
            set_mode(&bin_dir, 0o700);
            let hub_exe = bin_dir.join("tessik-hub");
            let observation_path = root.join("observation.json");
            let spawn_log = root.join("spawn.log");
            let scenario_path = root.join("scenario.json");

            let object = scenario.as_object_mut().expect("scenario object");
            object.insert(
                "observationPath".to_string(),
                json!(observation_path.to_string_lossy()),
            );
            object.entry("observePaths").or_insert_with(|| {
                json!([
                    {"name": "overlay", "path": "config-overlay.yaml"},
                    {"name": "cwd", "path": "cwd"},
                    {"name": "ompAgent", "path": ".omp/agent"},
                    {"name": "modelsYml", "path": ".omp/agent/models.yml"},
                ])
            });
            let mut scenario_bytes = serde_json::to_vec(&scenario).expect("encode scenario");
            scenario_bytes.push(b'\n');
            fs::write(&scenario_path, &scenario_bytes).expect("write scenario");
            set_mode(&scenario_path, 0o600);

            let script = format!(
                "#!/bin/sh\n\
                 case \"$1\" in\n\
                   --version) printf 'omp/{wrapper_version}\\n'; exit 0;;\n\
                 esac\n\
                 unset PWD SHLVL\n\
                 while IFS= read -r line; do printf '%s\\n' \"$line\"; done < {scenario} > \"$HOME/standin-scenario.json\"\n\
                 printf 'spawn\\n' >> {spawn_log}\n\
                 exec {standin} \"$@\"\n",
                scenario = shell_quote(&scenario_path),
                spawn_log = shell_quote(&spawn_log),
                standin = shell_quote(Path::new(STANDIN_PATH)),
            );
            let wrapper_path = bin_dir.join("omp-wrapper");
            {
                let _guard = exec_lock();
                fs::write(&wrapper_path, script.as_bytes()).expect("write wrapper");
                set_mode(&wrapper_path, 0o700);
            }
            let wrapper_hash = sha256_hex(script.as_bytes());

            let mut targets = serde_json::Map::new();
            for target in SUPPORTED_TARGETS {
                targets.insert(
                    target.to_string(),
                    json!({
                        "url": format!("https://example.test/omp/{OMP_VERSION}/{target}/omp"),
                        "sha256": wrapper_hash,
                    }),
                );
            }
            let manifest_value = json!({
                "version": OMP_VERSION,
                "protocol": 1,
                "targets": Value::Object(targets),
                "capabilities": { "native_mid_turn_steering": true },
            });
            let manifest_json = manifest_value.to_string();
            let loaded =
                load_manifest_bytes(manifest_json.as_bytes()).expect("test manifest valid");

            let mut ambient = BTreeMap::new();
            for (key, value) in [
                ("PATH", "/usr/bin:/bin"),
                ("LANG", "en_US.UTF-8"),
                ("LC_ALL", "C.UTF-8"),
                ("TMPDIR", "/tmp"),
                ("SSH_AUTH_SOCK", "/tmp/agent.sock"),
                ("DEEPSEEK_API_KEY", SENTINEL_KEY),
                ("ZAI_API_KEY", "sk-ambient-zai-sentinel"),
                ("OPENAI_API_KEY", "sk-ambient-openai-sentinel"),
                ("OMP_AUTH_BROKER_TOKEN", "broker-token-sentinel"),
                ("PI_CONFIG_FILES", "/evil.yaml"),
                ("XDG_CONFIG_HOME", "/tmp/xdg"),
                ("HTTP_PROXY", "http://proxy.invalid"),
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://otel.invalid"),
                ("HOME", "/home/ambient"),
            ] {
                ambient.insert(OsString::from(key), OsString::from(value));
            }

            Self {
                _dir: dir,
                tessik_home,
                hub_exe,
                wrapper_path,
                observation_path,
                spawn_log,
                loaded,
                ambient,
            }
        }

        fn request(&self, limits: RpcLimits) -> ContractProbeRequest<'_> {
            ContractProbeRequest::new(&self.loaded, &self.tessik_home, &self.hub_exe, limits)
                .with_override_path(Some(&self.wrapper_path))
                .with_ambient(Some(&self.ambient))
                .with_target(current_target())
        }

        fn run(&self, limits: RpcLimits) -> Result<ContractProbeOutcome, ContractProbeError> {
            let _guard = exec_lock();
            run_contract_probe(self.request(limits))
        }

        fn omp_dir(&self) -> PathBuf {
            self.tessik_home.join("omp")
        }

        fn assert_no_leftovers(&self) {
            let omp_dir = self.omp_dir();
            if omp_dir.is_dir() {
                let mut entries: Vec<String> = fs::read_dir(&omp_dir)
                    .expect("read omp dir")
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                    .collect();
                entries.sort();
                assert!(
                    entries.is_empty(),
                    "contract probe left temp entries under omp dir: {entries:?}"
                );
            }
        }

        fn spawn_count(&self) -> usize {
            fs::read_to_string(&self.spawn_log)
                .map(|text| text.lines().count())
                .unwrap_or(0)
        }

        fn read_observation(&self) -> Value {
            let bytes = fs::read(&self.observation_path).unwrap_or_else(|error| {
                panic!(
                    "failed to read observation {}: {error}",
                    self.observation_path.display()
                )
            });
            serde_json::from_slice(&bytes).expect("observation is valid JSON")
        }

        fn manifest_with_hash(&self, hash: &str) -> LoadedOmpManifest {
            let mut targets = serde_json::Map::new();
            for target in SUPPORTED_TARGETS {
                targets.insert(
                    target.to_string(),
                    json!({
                        "url": format!("https://example.test/omp/{OMP_VERSION}/{target}/omp"),
                        "sha256": hash,
                    }),
                );
            }
            let manifest_value = json!({
                "version": OMP_VERSION,
                "protocol": 1,
                "targets": Value::Object(targets),
                "capabilities": { "native_mid_turn_steering": true },
            });
            load_manifest_bytes(manifest_value.to_string().as_bytes())
                .expect("variant test manifest valid")
        }
    }

    fn request_for<'a>(
        fixture: &'a ContractFixture,
        manifest: &'a LoadedOmpManifest,
        override_path: Option<&'a Path>,
        limits: RpcLimits,
    ) -> ContractProbeRequest<'a> {
        ContractProbeRequest::new(manifest, &fixture.tessik_home, &fixture.hub_exe, limits)
            .with_override_path(override_path)
            .with_ambient(Some(&fixture.ambient))
            .with_target(current_target())
    }

    fn run_locked(
        request: ContractProbeRequest<'_>,
    ) -> Result<ContractProbeOutcome, ContractProbeError> {
        let _guard = exec_lock();
        run_contract_probe(request)
    }

    const FOREIGN_OWNED_SCAN_DIRS: &[&str] = &[
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
        "/opt/homebrew/bin",
    ];

    fn find_foreign_owned_executable(euid: u32) -> Option<(PathBuf, String)> {
        use std::os::unix::fs::MetadataExt;

        for directory in FOREIGN_OWNED_SCAN_DIRS {
            let Ok(entries) = fs::read_dir(directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(metadata) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if !metadata.file_type().is_file()
                    || metadata.uid() == euid
                    || metadata.mode() & 0o022 != 0
                    || metadata.mode() & 0o100 == 0
                {
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                return Some((path, sha256_hex(&bytes)));
            }
        }
        None
    }

    fn foreign_owned_override(fixture: &ContractFixture) -> Option<(PathBuf, String)> {
        let euid = nix::unistd::geteuid().as_raw();
        if euid == 0 {
            let candidate = fixture
                .hub_exe
                .parent()
                .expect("fixture bin dir")
                .join("foreign-owned-omp");
            let script = b"#!/bin/sh\nexit 0\n";
            fs::write(&candidate, script).expect("write foreign-owned fixture");
            set_mode(&candidate, 0o700);
            let foreign_uid = if euid == 65534 { 65533 } else { 65534 };
            if std::os::unix::fs::chown(&candidate, Some(foreign_uid), None).is_ok() {
                return Some((candidate, sha256_hex(script)));
            }
            let _ = fs::remove_file(&candidate);
        }
        find_foreign_owned_executable(euid)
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
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn control_commands(observation: &Value) -> &Vec<Value> {
        observation["lifecycle"]["controlCommands"]
            .as_array()
            .expect("controlCommands array")
    }

    fn observed_path<'a>(observation: &'a Value, name: &str) -> &'a Value {
        observation["observedPaths"]
            .as_array()
            .expect("observedPaths array")
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap_or_else(|| panic!("observed path `{name}` missing: {observation}"))
    }

    #[test]
    fn contract_probe_measures_native_steering_and_emits_normalized_events() {
        let fixture = ContractFixture::new(success_scenario());
        let outcome = fixture.run(RpcLimits::default()).expect("contract probe");
        let ContractProbeOutcome::Completed(report) = outcome else {
            panic!("expected completed contract probe, got {outcome:?}");
        };

        assert_eq!(report.manifest_sha256, fixture.loaded.sha256);
        assert_eq!(report.omp_version, OMP_VERSION);
        assert_eq!(report.protocol, 2);
        assert!(report.capabilities.native_mid_turn_steering);
        assert_eq!(
            report.verified_default_models,
            vec![
                "deepseek/deepseek-v4-flash".to_string(),
                "zai/glm-5.3-flashx".to_string(),
            ]
        );

        assert!(report.events.iter().any(|event| matches!(
            event,
            SessionEvent::UserMessage(message)
                if !message.steering && message.text == CONTRACT_PROBE_PROMPT
        )));
        assert!(report.events.iter().any(|event| matches!(
            event,
            SessionEvent::UserMessage(message)
                if message.steering && message.text == CONTRACT_PROBE_STEER_MESSAGE
        )));
        assert!(report.events.iter().any(|event| matches!(
            event,
            SessionEvent::SteeringUpdated(update)
                if update.queued_steering > 0 || update.live_steered > 0
        )));
        assert!(
            report
                .events
                .iter()
                .any(|event| matches!(event, SessionEvent::AssistantMessage(_)))
        );
        assert!(
            report
                .events
                .iter()
                .any(|event| matches!(event, SessionEvent::AssistantDelta(_)))
        );

        let serialized = serialize_contract_probe_report(&report).expect("serialize report");
        let verified = verify_contract_probe_output(&serialized).expect("verify report output");
        assert_eq!(verified, report);
        assert!(!serialized.contains(SENTINEL_KEY));
        assert!(!serialized.contains("tessik-state"));

        assert_eq!(
            fixture.spawn_count(),
            2,
            "scratch probe plus contract child"
        );
        let observation = fixture.read_observation();
        let commands = control_commands(&observation);
        assert!(commands.iter().any(|command| {
            command["type"] == "prompt" && command["message"] == CONTRACT_PROBE_PROMPT
        }));
        assert!(commands.iter().any(|command| {
            command["type"] == "steer" && command["message"] == CONTRACT_PROBE_STEER_MESSAGE
        }));
        assert!(
            commands
                .iter()
                .any(|command| command["type"] == "set_host_tools")
        );
        let model_switches: Vec<&Value> = commands
            .iter()
            .filter(|command| command["type"] == "set_model")
            .collect();
        assert_eq!(model_switches.len(), 2);
        assert_eq!(model_switches[0]["provider"], "zai");
        assert_eq!(model_switches[0]["modelId"], "glm-5.3-flashx");
        assert_eq!(model_switches[1]["provider"], "deepseek");
        assert_eq!(model_switches[1]["modelId"], "deepseek-v4-flash");

        let argv: Vec<String> = observation["argv"]
            .as_array()
            .expect("argv array")
            .iter()
            .map(|value| value.as_str().expect("argv string").to_string())
            .collect();
        for required in [
            "--mode",
            "rpc",
            "--no-ui",
            "--no-extensions",
            "--no-skills",
            "--no-rules",
            "--no-lsp",
            "--no-pty",
            "--no-tools",
            "--approval-mode",
            "yolo",
            "--model",
            "deepseek/deepseek-v4-flash",
        ] {
            assert!(
                argv.iter().any(|arg| arg == required),
                "missing launch arg {required}: {argv:?}"
            );
        }
        let env_keys: Vec<&str> = observation["envKeys"]
            .as_array()
            .expect("envKeys array")
            .iter()
            .filter_map(Value::as_str)
            .filter(|key| !RUNTIME_INJECTED_ENV_KEYS.contains(key))
            .collect();
        for forbidden in [
            "DEEPSEEK_API_KEY",
            "ZAI_API_KEY",
            "OPENAI_API_KEY",
            "OMP_AUTH_BROKER_TOKEN",
            "PI_CONFIG_FILES",
            "XDG_CONFIG_HOME",
            "HTTP_PROXY",
            "OTEL_EXPORTER_OTLP_ENDPOINT",
        ] {
            assert!(
                !env_keys.contains(&forbidden),
                "ambient variable {forbidden} leaked into child env: {env_keys:?}"
            );
        }
        let env_values = observation["envValues"]
            .as_object()
            .expect("envValues object");
        assert!(
            !env_values
                .values()
                .any(|value| value.as_str() == Some(SENTINEL_KEY))
        );

        let models = observed_path(&observation, "modelsYml");
        assert_eq!(models["exists"], true);
        assert_eq!(models["isFile"], true);
        assert_eq!(models["mode"], "0600");
        assert_eq!(observed_path(&observation, "overlay")["mode"], "0600");
        assert_eq!(observed_path(&observation, "ompAgent")["mode"], "0700");
        assert_eq!(observed_path(&observation, "cwd")["mode"], "0700");

        fixture.assert_no_leftovers();
    }

    #[test]
    fn contract_probe_accepts_flattened_standin_control_envelopes() {
        let mut scenario = success_scenario();
        scenario["genericResponses"] = json!(false);
        let fixture = ContractFixture::new(scenario);
        let outcome = fixture.run(RpcLimits::default()).expect("contract probe");
        let ContractProbeOutcome::Completed(report) = outcome else {
            panic!("expected completed contract probe, got {outcome:?}");
        };

        assert!(report.capabilities.native_mid_turn_steering);
        assert!(report.events.iter().any(|event| matches!(
            event,
            SessionEvent::UserMessage(message)
                if message.steering && message.text == CONTRACT_PROBE_STEER_MESSAGE
        )));
        assert!(report.events.iter().any(|event| matches!(
            event,
            SessionEvent::SteeringUpdated(update)
                if update.queued_steering > 0 || update.live_steered > 0
        )));
        assert!(
            report
                .events
                .iter()
                .any(|event| matches!(event, SessionEvent::AssistantMessage(_)))
        );
        let serialized = serialize_contract_probe_report(&report).expect("serialize report");
        assert_eq!(
            verify_contract_probe_output(&serialized).expect("verify report output"),
            report
        );
        fixture.assert_no_leftovers();
    }

    #[test]
    fn contract_probe_reports_false_when_steer_is_refused() {
        let fixture = ContractFixture::new(no_injection_scenario("refuse"));
        let outcome = fixture.run(RpcLimits::default()).expect("contract probe");
        let ContractProbeOutcome::Completed(report) = outcome else {
            panic!("expected completed contract probe, got {outcome:?}");
        };
        assert!(!report.capabilities.native_mid_turn_steering);
        assert!(!report.events.iter().any(|event| matches!(
            event,
            SessionEvent::UserMessage(message) if message.steering
        )));
        let serialized = serialize_contract_probe_report(&report).expect("serialize report");
        assert_eq!(
            verify_contract_probe_output(&serialized).expect("false report verifies"),
            report
        );
        fixture.assert_no_leftovers();
    }

    #[test]
    fn contract_probe_reports_false_when_steer_ack_lacks_injection() {
        let fixture = ContractFixture::new(no_injection_scenario("success"));
        let outcome = fixture.run(RpcLimits::default()).expect("contract probe");
        let ContractProbeOutcome::Completed(report) = outcome else {
            panic!("expected completed contract probe, got {outcome:?}");
        };
        assert!(
            !report.capabilities.native_mid_turn_steering,
            "idle steer acknowledgement alone must not prove native mid-turn steering"
        );
        assert!(!report.events.iter().any(|event| matches!(
            event,
            SessionEvent::UserMessage(message) if message.steering
        )));
        let serialized = serialize_contract_probe_report(&report).expect("serialize report");
        assert_eq!(
            verify_contract_probe_output(&serialized).expect("false report verifies"),
            report
        );
        let observation = fixture.read_observation();
        assert!(
            control_commands(&observation)
                .iter()
                .any(|command| command["type"] == "steer")
        );
        fixture.assert_no_leftovers();
    }

    #[test]
    fn contract_probe_measures_steering_injection_regardless_of_steer_ack_shape() {
        let cases = [
            ("generic_refused_ack", true, json!({"reply": "refuse"})),
            ("flat_refused_ack", false, json!({"reply": "refuse"})),
            (
                "flat_omitted_ack",
                false,
                json!({"frame": {"type": "steer_result"}}),
            ),
            (
                "flat_misshapen_ack",
                false,
                json!({"frame": {"type": "steer_result", "success": "yes"}}),
            ),
        ];
        for (name, generic_responses, steer) in cases {
            let mut scenario = success_scenario();
            scenario["genericResponses"] = json!(generic_responses);
            scenario["steer"] = steer;
            let fixture = ContractFixture::new(scenario);
            let outcome = fixture
                .run(RpcLimits::default())
                .unwrap_or_else(|error| panic!("{name}: contract probe failed: {error}"));
            let ContractProbeOutcome::Completed(report) = outcome else {
                panic!("{name}: expected completed contract probe, got {outcome:?}");
            };
            assert!(
                report.capabilities.native_mid_turn_steering,
                "{name}: injected mid-turn steering must measure true"
            );
            assert!(report.events.iter().any(|event| matches!(
                event,
                SessionEvent::UserMessage(message)
                    if message.steering && message.text == CONTRACT_PROBE_STEER_MESSAGE
            )));
            let serialized = serialize_contract_probe_report(&report).expect("serialize report");
            assert_eq!(
                verify_contract_probe_output(&serialized)
                    .unwrap_or_else(|error| panic!("{name}: report must verify: {error}")),
                report
            );
            fixture.assert_no_leftovers();
        }
    }

    #[test]
    fn contract_probe_rejects_checksum_mismatch_before_spawn() {
        let fixture = ContractFixture::new(success_scenario());
        let wrong_hash = "b".repeat(64);
        let manifest = fixture.manifest_with_hash(&wrong_hash);
        let request = request_for(
            &fixture,
            &manifest,
            Some(&fixture.wrapper_path),
            RpcLimits::default(),
        );
        let error = run_locked(request).expect_err("checksum mismatch must refuse");
        match &error {
            ContractProbeError::Binary(OmpBinaryError::ChecksumMismatch { expected, .. }) => {
                assert_eq!(expected, &wrong_hash);
            }
            other => panic!("expected checksum mismatch, got {other:?}"),
        }
        assert!(
            !error
                .to_string()
                .contains(fixture.wrapper_path.to_string_lossy().as_ref()),
            "sanitized Display must not leak paths: {error}"
        );
        assert_eq!(fixture.spawn_count(), 0);
        fixture.assert_no_leftovers();
    }

    #[test]
    fn contract_probe_rejects_group_or_world_writable_override() {
        let fixture = ContractFixture::new(success_scenario());
        for mode in [0o720, 0o702] {
            set_mode(&fixture.wrapper_path, mode);
            let error = fixture
                .run(RpcLimits::default())
                .expect_err("writable override must refuse");
            assert_eq!(
                error,
                ContractProbeError::Binary(OmpBinaryError::WritableByOthers {
                    path: fixture.wrapper_path.clone(),
                })
            );
            assert_eq!(fixture.spawn_count(), 0);
            fixture.assert_no_leftovers();
        }
    }

    #[test]
    fn contract_probe_rejects_non_executable_override() {
        let fixture = ContractFixture::new(success_scenario());
        set_mode(&fixture.wrapper_path, 0o600);
        let error = fixture
            .run(RpcLimits::default())
            .expect_err("non-executable override must refuse");
        assert_eq!(
            error,
            ContractProbeError::Binary(OmpBinaryError::NotExecutable {
                path: fixture.wrapper_path.clone(),
            })
        );
        assert_eq!(fixture.spawn_count(), 0);
        fixture.assert_no_leftovers();
    }

    #[test]
    fn contract_probe_rejects_wrong_owner_override() {
        let fixture = ContractFixture::new(success_scenario());
        let Some((candidate, hash)) = foreign_owned_override(&fixture) else {
            eprintln!(
                "skipping contract_probe_rejects_wrong_owner_override: environment exposes no \
                 foreign-owned regular executable; deterministic WrongOwner coverage lives in \
                 tessik-agent unit test omp::binary::tests::unix_permission_checks_match_contract"
            );
            return;
        };
        let manifest = fixture.manifest_with_hash(&hash);
        let request = request_for(&fixture, &manifest, Some(&candidate), RpcLimits::default());
        let error = run_locked(request).expect_err("wrong owner must refuse");
        assert_eq!(
            error,
            ContractProbeError::Binary(OmpBinaryError::WrongOwner { path: candidate })
        );
        assert_eq!(fixture.spawn_count(), 0);
        fixture.assert_no_leftovers();
    }

    #[test]
    fn contract_probe_rejects_version_mismatch_override() {
        let fixture = ContractFixture::with_version(success_scenario(), "18.12.999");
        let error = fixture
            .run(RpcLimits::default())
            .expect_err("version mismatch must refuse");
        assert_eq!(
            error,
            ContractProbeError::Binary(OmpBinaryError::VersionMismatch {
                expected: format!("omp/{OMP_VERSION}"),
                actual: "omp/18.12.999".to_string(),
            })
        );
        assert!(
            !error
                .to_string()
                .contains(fixture.wrapper_path.to_string_lossy().as_ref()),
            "sanitized Display must not leak paths: {error}"
        );
        assert_eq!(fixture.spawn_count(), 0);
        fixture.assert_no_leftovers();
    }

    #[test]
    fn contract_probe_skips_cleanly_when_disabled_or_binary_missing() {
        let fixture = ContractFixture::new(success_scenario());

        let disabled = run_locked(fixture.request(RpcLimits::default()).with_enabled(false))
            .expect("disabled probe skips");
        assert_eq!(
            disabled,
            ContractProbeOutcome::Skipped(ContractProbeSkipReason::NotConfigured)
        );
        assert_eq!(fixture.spawn_count(), 0);
        fixture.assert_no_leftovers();

        let missing_skip = run_locked(
            ContractProbeRequest::new(
                &fixture.loaded,
                &fixture.tessik_home,
                &fixture.hub_exe,
                RpcLimits::default(),
            )
            .with_override_path(None)
            .with_ambient(Some(&fixture.ambient))
            .with_target(current_target())
            .with_skip_when_binary_missing(true),
        )
        .expect("missing binary skips");
        assert_eq!(
            missing_skip,
            ContractProbeOutcome::Skipped(ContractProbeSkipReason::BinaryMissing)
        );
        assert_eq!(fixture.spawn_count(), 0);
        fixture.assert_no_leftovers();

        let missing_override = fixture.tessik_home.join("missing-omp");
        let missing_override_skip = run_locked(
            request_for(
                &fixture,
                &fixture.loaded,
                Some(&missing_override),
                RpcLimits::default(),
            )
            .with_skip_when_binary_missing(true),
        )
        .expect("missing override skips in skip mode");
        assert_eq!(
            missing_override_skip,
            ContractProbeOutcome::Skipped(ContractProbeSkipReason::BinaryMissing)
        );
        assert_eq!(fixture.spawn_count(), 0);
        fixture.assert_no_leftovers();

        let error = run_locked(
            ContractProbeRequest::new(
                &fixture.loaded,
                &fixture.tessik_home,
                &fixture.hub_exe,
                RpcLimits::default(),
            )
            .with_override_path(None)
            .with_ambient(Some(&fixture.ambient))
            .with_target(current_target()),
        )
        .expect_err("missing binary is an error when not in skip mode");
        assert!(matches!(
            error,
            ContractProbeError::Binary(OmpBinaryError::Missing { .. })
        ));
        assert_eq!(fixture.spawn_count(), 0);
        fixture.assert_no_leftovers();
    }

    #[test]
    fn contract_probe_timeout_disposes_child_and_removes_temp_home() {
        let fixture = ContractFixture::new(steer_timeout_scenario());
        let limits = RpcLimits {
            control_command_timeout: Duration::from_millis(500),
            ..RpcLimits::default()
        };
        let error = fixture
            .run(limits)
            .expect_err("ignored steer command must time out");
        assert!(matches!(
            error,
            ContractProbeError::Steering(ContractProbeSteeringError::Command(
                RpcFailure::CommandTimeout {
                    command: CommandKind::Steer,
                    ..
                }
            ))
        ));
        assert_eq!(fixture.spawn_count(), 2);
        fixture.assert_no_leftovers();

        let observation = fixture.read_observation();
        let pid = observation["pid"]
            .as_u64()
            .expect("contract child pid recorded") as u32;
        // Error paths dispose and reap the child synchronously before returning.
        assert!(
            !pid_alive(pid),
            "contract probe left child process {pid} alive after timeout"
        );
    }
}
