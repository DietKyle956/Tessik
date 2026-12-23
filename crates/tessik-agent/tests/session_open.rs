//! Real-spawn acceptance tests for TES-65 Session open handshake, host tool
//! surface verification, lazy spawn, and whole-map tool replacement.
//!
//! These tests drive the public `Session` handle against the real
//! `tessik-omp-standin` child over pipes and never spawn OMP.

mod common;

#[cfg(unix)]
mod unix {
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use crate::common::NoopHandler;
    use serde_json::{Value, json};
    use tessik_agent::launch::{
        HostEnvironment, LaunchError, SessionModel, SessionProfile, SessionRequest,
    };
    use tessik_agent::omp::{OmpCapabilities, VerifiedOmpBinary};
    use tessik_agent::rpc::error::{
        CapabilityMismatchDetail, HandshakeStage, InvalidToolDefinitionReason, ProtocolFailure,
        RpcFailure,
    };
    use tessik_agent::rpc::limits::RpcLimits;
    use tessik_agent::rpc::schema::canonical_schema_hash;
    use tessik_agent::session::{Session, SessionCommandError, SessionState};
    use tessik_contract::Provider;
    use tessik_core::keychain::{Keychain, KeychainError};
    use tessik_core::secret::Secret;
    use tessik_core::{HostToolHandler, HostToolScope};

    const STANDIN_PATH: &str = env!("CARGO_BIN_EXE_tessik-omp-standin");
    const OMP_VERSION: &str = "18.12.6";
    const SENTINEL_KEY: &str = "sk-session-open-sentinel-7a3f9c2e1b";
    const READY_TIMEOUT: Duration = Duration::from_millis(25);
    const CONTROL_STAGE_TIMEOUT: Duration = Duration::from_millis(500);

    struct FakeKeychain {
        entries: BTreeMap<String, Secret>,
    }

    impl FakeKeychain {
        fn new() -> Self {
            let mut entries = BTreeMap::new();
            entries.insert("deepseek".to_string(), Secret::new(SENTINEL_KEY));
            entries.insert("zai".to_string(), Secret::new("sk-zai-sentinel-4d2a"));
            Self { entries }
        }
    }

    impl Keychain for FakeKeychain {
        fn store(&self, _account: &str, _secret: &Secret) -> Result<(), KeychainError> {
            Ok(())
        }

        fn load(&self, account: &str) -> Result<Secret, KeychainError> {
            self.entries
                .get(account)
                .cloned()
                .ok_or(KeychainError::NotFound)
        }

        fn delete(&self, _account: &str) -> Result<(), KeychainError> {
            Ok(())
        }
    }

    struct TestWorld {
        dir: tempfile::TempDir,
        keychain: FakeKeychain,
        store: Arc<tessik_store::Store>,
    }

    impl TestWorld {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let store =
                Arc::new(tessik_store::Store::open(&dir.path().join("hub.db")).expect("store"));
            Self {
                dir,
                keychain: FakeKeychain::new(),
                store,
            }
        }

        fn tessik_home(&self) -> PathBuf {
            self.dir.path().join("tessik-state")
        }

        fn open(
            &self,
            profile: SessionProfile,
            host_tools: Vec<Value>,
            limits: RpcLimits,
        ) -> Result<Session<'_>, LaunchError> {
            let tessik_home = self.tessik_home();
            let worktree = self.dir.path().join("worktree");
            if !profile.is_mind() {
                fs::create_dir_all(&worktree).expect("worktree");
            }
            let request = SessionRequest::new(
                &tessik_home,
                "session-open",
                profile,
                test_model(),
                "system prompt",
                (!profile.is_mind()).then_some(worktree.as_path()),
            );
            let scope = if profile.is_mind() {
                HostToolScope::Mind
            } else {
                HostToolScope::Drone {
                    task_id: "task-open".to_string(),
                    drone_id: "drone-open".to_string(),
                }
            };
            let handler: Arc<dyn HostToolHandler> = Arc::new(NoopHandler { scope });
            Session::open(
                request,
                host_environment(),
                binary(),
                &self.keychain,
                host_tools,
                handler,
                self.store.clone(),
                limits,
            )
        }

        fn open_session(
            &self,
            profile: SessionProfile,
            host_tools: Vec<Value>,
            limits: RpcLimits,
        ) -> Session<'_> {
            self.open(profile, host_tools, limits)
                .expect("open session")
        }
    }

    fn binary() -> VerifiedOmpBinary {
        VerifiedOmpBinary {
            path: PathBuf::from(STANDIN_PATH),
            version: OMP_VERSION.to_string(),
            capabilities: OmpCapabilities {
                native_mid_turn_steering: true,
            },
        }
    }

    fn host_environment() -> HostEnvironment {
        HostEnvironment::new(
            "Session Author",
            "session-author@example.test",
            "Session Committer",
        )
    }

    fn test_model() -> SessionModel {
        SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").expect("model")
    }

    fn mind_host_tools() -> Vec<Value> {
        vec![
            json!({
                "name": "read_guidance",
                "description": "Read standing guidance",
                "parameters": {
                    "type": "object",
                    "properties": {"section": {"type": "string"}},
                    "required": ["section"],
                },
            }),
            json!({
                "name": "create_card",
                "label": "Create Card",
                "description": "Create a card for the Citizen",
                "parameters": {
                    "properties": {
                        "body": {"type": "string"},
                        "title": {"type": "string"},
                    },
                    "required": ["body"],
                    "type": "object",
                },
            }),
            json!({
                "name": "submit_report",
                "description": "Submit a report",
                "parameters": {
                    "type": "object",
                    "properties": {"summary": {"type": "string"}},
                },
                "hidden": false,
                "loadMode": "eager",
                "readsSkillUris": [],
                "additionalHint": {"kept": true},
            }),
            json!({
                "name": "core_invented_mind_tool",
                "description": "Arbitrary core-supplied Mind tool",
                "parameters": {
                    "type": "object",
                    "properties": {"detail": {"type": "string"}},
                },
            }),
        ]
    }

    fn drone_host_tools() -> Vec<Value> {
        vec![
            json!({
                "name": "read_guidance",
                "description": "Read standing guidance",
                "parameters": {
                    "type": "object",
                    "properties": {"section": {"type": "string"}},
                    "required": ["section"],
                },
            }),
            json!({
                "name": "submit_report",
                "description": "Submit a report",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "summary": {"type": "string"},
                        "evidence": {"type": "array", "items": {"type": "string"}},
                    },
                    "required": ["summary"],
                },
            }),
            json!({
                "name": "core_invented_drone_tool",
                "description": "Arbitrary core-supplied Drone tool",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "target": {"type": "string"},
                        "flags": {"type": "array", "items": {"type": "integer"}},
                    },
                },
            }),
        ]
    }

    fn builtin_tools(profile: SessionProfile) -> Value {
        if profile.is_mind() {
            json!([])
        } else {
            json!([
                {"name": "read"},
                {"name": "bash"},
                {"name": "edit"},
                {"name": "write"},
            ])
        }
    }

    fn stateful_scenario(profile: SessionProfile) -> Value {
        json!({
            "getState": {
                "statefulTools": true,
                "builtinTools": builtin_tools(profile),
            },
        })
    }

    fn write_scenario(session: &Session<'_>, scenario: &Value) {
        let path = session
            .prepared()
            .paths()
            .home
            .join("standin-scenario.json");
        fs::write(
            &path,
            serde_json::to_vec(scenario).expect("serialize scenario"),
        )
        .expect("write scenario");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("scenario mode");
    }

    fn observation_path(session: &Session<'_>) -> PathBuf {
        session
            .prepared()
            .paths()
            .home
            .join("standin-observation.json")
    }

    fn read_observation(path: &Path) -> Value {
        let bytes = fs::read(path).unwrap_or_else(|error| {
            panic!("failed to read observation {}: {error}", path.display());
        });
        serde_json::from_slice(&bytes).expect("observation is valid JSON")
    }

    fn control_commands(observation: &Value) -> &Vec<Value> {
        observation["lifecycle"]["controlCommands"]
            .as_array()
            .expect("controlCommands array")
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

    fn assert_disposed(session: &Session<'_>, obs_path: &Path) -> Value {
        assert!(!session.is_spawned());
        assert_eq!(session.state(), SessionState::Prepared);
        let observation = read_observation(obs_path);
        let pid = u32::try_from(observation["pid"].as_u64().expect("observation pid"))
            .expect("pid fits u32");
        assert!(
            !pid_alive(pid),
            "child pid {pid} stayed alive after fail-closed disposal"
        );
        observation
    }

    fn assert_disposed_without_prompt(session: &Session<'_>, obs_path: &Path) -> Value {
        let observation = assert_disposed(session, obs_path);
        assert!(
            control_commands(&observation)
                .iter()
                .all(|command| command["type"] != "prompt"),
            "no prompt command may be observed on a failed open"
        );
        observation
    }

    fn expect_open_failure(
        session: &mut Session<'_>,
        obs_path: &Path,
        expected: RpcFailure,
    ) -> Value {
        let error = session
            .prompt("start")
            .expect_err("open handshake must fail closed");
        let actual = match error {
            SessionCommandError::Launch(LaunchError::Rpc(failure)) => failure,
            other => {
                panic!("expected SessionCommandError::Launch(LaunchError::Rpc), got {other:?}")
            }
        };
        assert_eq!(actual, expected);
        assert_disposed_without_prompt(session, obs_path)
    }

    fn expect_open_timeout(session: &mut Session<'_>, expected: RpcFailure) {
        let error = session
            .prompt("start")
            .expect_err("open handshake must time out");
        let actual = match error {
            SessionCommandError::Launch(LaunchError::Rpc(failure)) => failure,
            other => {
                panic!("expected SessionCommandError::Launch(LaunchError::Rpc), got {other:?}")
            }
        };
        assert_eq!(actual, expected);
        assert!(!session.is_spawned());
        assert_eq!(session.state(), SessionState::Prepared);
    }

    #[test]
    fn mind_open_handshake_is_lazy_and_sends_complete_host_tool_definitions() {
        let world = TestWorld::new();
        let tools = mind_host_tools();
        let mut session =
            world.open_session(SessionProfile::mind(), tools.clone(), RpcLimits::default());
        let obs_path = observation_path(&session);

        // Opening or consulting the Session must not spawn a child.
        assert_eq!(session.state(), SessionState::Prepared);
        assert!(!session.is_spawned());
        assert_eq!(session.host_tools(), tools.as_slice());
        assert!(
            !obs_path.exists(),
            "session spawn must be lazy until the first prompt or dispatch"
        );

        write_scenario(&session, &stateful_scenario(SessionProfile::mind()));
        session
            .prompt("start")
            .expect("mind open handshake succeeds");
        assert!(session.is_spawned());
        assert_eq!(session.state(), SessionState::Started);

        let observation = read_observation(&obs_path);
        let commands = control_commands(&observation);
        let types: Vec<&str> = commands
            .iter()
            .filter_map(|command| command["type"].as_str())
            .filter(|command_type| *command_type != "prompt")
            .collect();
        assert_eq!(
            types,
            [
                "negotiate_protocol",
                "get_state",
                "set_host_tools",
                "get_state",
            ]
        );
        let set_command = commands
            .iter()
            .find(|command| command["type"] == "set_host_tools")
            .expect("set_host_tools recorded");
        assert_eq!(set_command["tools"], Value::Array(tools));

        session.dispose();
        assert!(!session.is_spawned());
    }

    #[test]
    fn drone_open_handshake_succeeds_with_exact_builtins() {
        let world = TestWorld::new();
        let tools = drone_host_tools();
        let mut session =
            world.open_session(SessionProfile::drone(), tools.clone(), RpcLimits::default());
        let obs_path = observation_path(&session);
        assert!(!session.is_spawned());
        assert!(!obs_path.exists());

        write_scenario(&session, &stateful_scenario(SessionProfile::drone()));
        session
            .prompt("start")
            .expect("drone open handshake succeeds");
        assert!(session.is_spawned());

        let observation = read_observation(&obs_path);
        let commands = control_commands(&observation);
        let set_command = commands
            .iter()
            .find(|command| command["type"] == "set_host_tools")
            .expect("set_host_tools recorded");
        assert_eq!(set_command["tools"], Value::Array(tools));

        session.dispose();
        assert!(!session.is_spawned());
    }

    #[test]
    fn mind_open_handshake_succeeds_with_generic_omp_responses_and_parameters_schemas() {
        let world = TestWorld::new();
        let tools = mind_host_tools();
        let mut session =
            world.open_session(SessionProfile::mind(), tools.clone(), RpcLimits::default());
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "genericResponses": true,
                "getState": {
                    "statefulTools": true,
                    "builtinTools": [],
                },
            }),
        );

        session
            .prompt("start")
            .expect("generic OMP envelope handshake succeeds");
        assert!(session.is_spawned());
        let observation = read_observation(&obs_path);
        let commands = control_commands(&observation);
        let types: Vec<&str> = commands
            .iter()
            .filter_map(|command| command["type"].as_str())
            .filter(|command_type| *command_type != "prompt")
            .collect();
        assert_eq!(
            types,
            [
                "negotiate_protocol",
                "get_state",
                "set_host_tools",
                "get_state",
            ]
        );
        session.dispose();
        assert!(!session.is_spawned());
    }

    #[test]
    fn generic_omp_parameters_schema_mismatch_fails_closed() {
        let world = TestWorld::new();
        let tools = mind_host_tools();
        let expected_hash = canonical_schema_hash(&tools[1]);
        let wrong_parameters = json!({
            "type": "object",
            "properties": {"body": {"type": "string"}},
            "required": ["body"],
        });
        let mut session = world.open_session(SessionProfile::mind(), tools, RpcLimits::default());
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "genericResponses": true,
                "getState": {
                    "statefulTools": true,
                    "builtinTools": [],
                    "parametersOverrides": {
                        "create_card": wrong_parameters,
                    },
                },
            }),
        );

        let error = session
            .prompt("start")
            .expect_err("reported parameters mismatch must fail closed");
        let actual = match error {
            SessionCommandError::Launch(LaunchError::Rpc(failure)) => failure,
            other => {
                panic!("expected SessionCommandError::Launch(LaunchError::Rpc), got {other:?}")
            }
        };
        match actual {
            RpcFailure::CapabilityMismatch {
                detail:
                    CapabilityMismatchDetail::SchemaHashMismatch {
                        tool,
                        expected,
                        actual,
                    },
            } => {
                assert_eq!(tool, "create_card");
                assert_eq!(expected, expected_hash);
                let reported = actual.expect("reported schema hash");
                assert_ne!(reported, expected_hash);
            }
            other => panic!("expected schema hash mismatch, got {other:?}"),
        }
        assert_disposed_without_prompt(&session, &obs_path);
    }

    #[test]
    fn generic_omp_missing_reported_parameters_fails_closed() {
        let world = TestWorld::new();
        let tools = mind_host_tools();
        let expected_hash = canonical_schema_hash(&tools[1]);
        let mut session = world.open_session(SessionProfile::mind(), tools, RpcLimits::default());
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "genericResponses": true,
                "getState": {
                    "statefulTools": true,
                    "builtinTools": [],
                    "omitHostParameters": ["create_card"],
                },
            }),
        );

        expect_open_failure(
            &mut session,
            &obs_path,
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::SchemaHashMismatch {
                    tool: "create_card".to_string(),
                    expected: expected_hash,
                    actual: None,
                },
            },
        );
    }

    #[test]
    fn generic_omp_tool_names_mismatch_fails_closed() {
        let world = TestWorld::new();
        let tools = mind_host_tools();
        let expected: Vec<String> = tools
            .iter()
            .map(|tool| tool["name"].as_str().expect("name").to_string())
            .collect();
        let mut actual = expected.clone();
        actual.swap(0, 1);
        let mut session = world.open_session(SessionProfile::mind(), tools, RpcLimits::default());
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "genericResponses": true,
                "getState": {
                    "statefulTools": true,
                    "builtinTools": [],
                },
                "setHostTools": {
                    "toolNames": actual,
                },
            }),
        );

        expect_open_failure(
            &mut session,
            &obs_path,
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::ToolNamesMismatch { expected, actual },
            },
        );
    }

    #[test]
    fn missing_host_tool_after_install_fails_closed_and_disposes_child() {
        let world = TestWorld::new();
        let mut session = world.open_session(
            SessionProfile::mind(),
            mind_host_tools(),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "getState": {
                    "statefulTools": true,
                    "builtinTools": [],
                    "omitHostTools": ["submit_report"],
                },
            }),
        );

        expect_open_failure(
            &mut session,
            &obs_path,
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::MissingTool {
                    name: "submit_report".to_string(),
                },
            },
        );
    }

    #[test]
    fn unexpected_builtin_in_initial_get_state_fails_closed() {
        let world = TestWorld::new();
        let mut session = world.open_session(
            SessionProfile::mind(),
            mind_host_tools(),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "getState": {
                    "statefulTools": true,
                    "builtinTools": [{"name": "bash"}],
                },
            }),
        );

        expect_open_failure(
            &mut session,
            &obs_path,
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::UnexpectedBuiltin {
                    name: "bash".to_string(),
                },
            },
        );
    }

    #[test]
    fn returned_tool_names_must_match_requested_names_in_order() {
        let world = TestWorld::new();
        let tools = mind_host_tools();
        let expected: Vec<String> = tools
            .iter()
            .map(|tool| tool["name"].as_str().expect("name").to_string())
            .collect();
        let mut actual = expected.clone();
        actual.swap(0, 1);
        let mut session = world.open_session(SessionProfile::mind(), tools, RpcLimits::default());
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "getState": {
                    "statefulTools": true,
                    "builtinTools": [],
                },
                "setHostTools": {
                    "toolNames": actual,
                },
            }),
        );

        expect_open_failure(
            &mut session,
            &obs_path,
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::ToolNamesMismatch { expected, actual },
            },
        );
    }

    #[test]
    fn canonical_schema_hash_mismatch_fails_closed() {
        let world = TestWorld::new();
        let tools = mind_host_tools();
        let expected_hash = canonical_schema_hash(&tools[1]);
        let wrong_hash =
            "0000000000000000000000000000000000000000000000000000000000000000".to_string();
        let mut session = world.open_session(SessionProfile::mind(), tools, RpcLimits::default());
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "getState": {
                    "statefulTools": true,
                    "builtinTools": [],
                    "schemaHashOverrides": {
                        "create_card": wrong_hash,
                    },
                },
            }),
        );

        expect_open_failure(
            &mut session,
            &obs_path,
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::SchemaHashMismatch {
                    tool: "create_card".to_string(),
                    expected: expected_hash,
                    actual: Some(wrong_hash),
                },
            },
        );
    }

    #[test]
    fn missing_schema_hash_in_reget_state_fails_closed_with_schema_hash_mismatch() {
        let world = TestWorld::new();
        let tools = mind_host_tools();
        let expected_hash = canonical_schema_hash(&tools[1]);
        let mut session = world.open_session(SessionProfile::mind(), tools, RpcLimits::default());
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "getState": {
                    "statefulTools": true,
                    "builtinTools": [],
                    "omitHostSchemaHash": ["create_card"],
                },
            }),
        );

        expect_open_failure(
            &mut session,
            &obs_path,
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::SchemaHashMismatch {
                    tool: "create_card".to_string(),
                    expected: expected_hash,
                    actual: None,
                },
            },
        );
    }

    #[test]
    fn duplicate_dump_tool_entry_fails_closed() {
        let world = TestWorld::new();
        let mut session = world.open_session(
            SessionProfile::mind(),
            mind_host_tools(),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "getState": {
                    "statefulTools": true,
                    "builtinTools": [],
                    "duplicateHostTools": ["create_card"],
                },
            }),
        );

        expect_open_failure(
            &mut session,
            &obs_path,
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::DuplicateTool {
                    name: "create_card".to_string(),
                },
            },
        );
    }

    #[test]
    fn protocol_refusal_fails_closed_with_typed_protocol_error() {
        let world = TestWorld::new();
        let mut session = world.open_session(
            SessionProfile::mind(),
            mind_host_tools(),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "negotiate": {"reply": "refuse"},
                "getState": {"statefulTools": true, "builtinTools": []},
            }),
        );

        expect_open_failure(
            &mut session,
            &obs_path,
            RpcFailure::Protocol {
                failure: ProtocolFailure::NegotiationRefused,
            },
        );
    }

    #[test]
    fn ready_protocol_version_and_supported_versions_mismatches_fail_closed() {
        let cases = [
            (
                json!({
                    "protocolVersion": 2,
                    "supportedProtocolVersions": [2],
                }),
                ProtocolFailure::ReadyProtocolVersion {
                    expected: 1,
                    actual: Some(2),
                },
            ),
            (
                json!({
                    "protocolVersion": 1,
                    "supportedProtocolVersions": [1, 3],
                }),
                ProtocolFailure::ReadySupportedVersions { required: 2 },
            ),
        ];
        for (ready_fields, expected_failure) in cases {
            let world = TestWorld::new();
            let mut session = world.open_session(
                SessionProfile::mind(),
                mind_host_tools(),
                RpcLimits::default(),
            );
            let obs_path = observation_path(&session);
            let mut ready = json!({
                "type": "ready",
                "maxFrameBytes": 1048576,
                "maxReassembledFrameBytes": 67108864,
            });
            for (key, value) in ready_fields.as_object().expect("object") {
                ready[key] = value.clone();
            }
            write_scenario(
                &session,
                &json!({
                    "readyFrame": ready,
                    "getState": {"statefulTools": true, "builtinTools": []},
                }),
            );

            expect_open_failure(
                &mut session,
                &obs_path,
                RpcFailure::Protocol {
                    failure: expected_failure,
                },
            );
        }
    }

    #[test]
    fn ready_timeout_fails_closed_with_handshake_timeout() {
        let world = TestWorld::new();
        let limits = RpcLimits {
            ready_timeout: READY_TIMEOUT,
            ..RpcLimits::default()
        };
        let mut session = world.open_session(SessionProfile::mind(), mind_host_tools(), limits);
        write_scenario(&session, &json!({"emitReady": false}));

        expect_open_timeout(
            &mut session,
            RpcFailure::HandshakeTimeout {
                stage: HandshakeStage::Ready,
                timeout: READY_TIMEOUT,
            },
        );
    }

    #[test]
    fn control_ack_timeouts_map_to_stage_specific_handshake_timeouts() {
        let cases = [
            (
                json!({
                    "negotiate": {"reply": "ignore"},
                    "getState": {"statefulTools": true, "builtinTools": []},
                }),
                HandshakeStage::NegotiateProtocol,
            ),
            (
                json!({
                    "negotiate": {"reply": "success"},
                    "getState": {"reply": "ignore", "statefulTools": true, "builtinTools": []},
                }),
                HandshakeStage::GetState,
            ),
            (
                json!({
                    "negotiate": {"reply": "success"},
                    "getState": {"statefulTools": true, "builtinTools": []},
                    "setHostTools": {"reply": "ignore"},
                }),
                HandshakeStage::SetHostTools,
            ),
        ];
        for (scenario, stage) in cases {
            let world = TestWorld::new();
            let limits = RpcLimits {
                control_command_timeout: CONTROL_STAGE_TIMEOUT,
                ..RpcLimits::default()
            };
            let mut session = world.open_session(SessionProfile::mind(), mind_host_tools(), limits);
            write_scenario(&session, &scenario);

            expect_open_timeout(
                &mut session,
                RpcFailure::HandshakeTimeout {
                    stage,
                    timeout: CONTROL_STAGE_TIMEOUT,
                },
            );
        }
    }

    #[test]
    fn repeated_prompts_reuse_one_verified_child_without_respawning() {
        let world = TestWorld::new();
        let mut session = world.open_session(
            SessionProfile::mind(),
            mind_host_tools(),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);
        write_scenario(&session, &stateful_scenario(SessionProfile::mind()));

        session
            .prompt("first")
            .expect("first prompt starts session");
        let first_observation = read_observation(&obs_path);
        let first_pid = first_observation["pid"]
            .as_u64()
            .expect("first observation pid");
        let first_started = first_observation["lifecycle"]["started"].clone();
        assert!(first_started.is_object(), "first start must be observed");
        session
            .prompt("second")
            .expect("second prompt reuses connection");

        let observation = read_observation(&obs_path);
        assert_eq!(
            observation["pid"].as_u64(),
            Some(first_pid),
            "second prompt must reuse the spawned child"
        );
        assert_eq!(
            observation["lifecycle"]["started"], first_started,
            "second prompt must not record another child start"
        );
        let commands = control_commands(&observation);
        let count = |command_type: &str| {
            commands
                .iter()
                .filter(|command| command["type"] == command_type)
                .count()
        };
        assert_eq!(count("negotiate_protocol"), 1);
        assert_eq!(count("get_state"), 2);
        assert_eq!(count("set_host_tools"), 1);

        session.dispose();
        assert!(!session.is_spawned());
    }

    #[test]
    fn prestart_set_host_tools_replaces_stored_set_without_spawning() {
        let world = TestWorld::new();
        let replacement = drone_host_tools();
        let mut session = world.open_session(
            SessionProfile::mind(),
            mind_host_tools(),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);

        session
            .set_host_tools(replacement.clone())
            .expect("prestart replacement stores definitions");
        assert!(!session.is_spawned());
        assert_eq!(session.host_tools(), replacement.as_slice());
        assert!(!obs_path.exists(), "prestart replacement must not spawn");

        write_scenario(&session, &stateful_scenario(SessionProfile::mind()));
        session
            .prompt("start")
            .expect("handshake sends replacement set");
        let observation = read_observation(&obs_path);
        let set_command = control_commands(&observation)
            .iter()
            .find(|command| command["type"] == "set_host_tools")
            .expect("set_host_tools recorded");
        assert_eq!(set_command["tools"], Value::Array(replacement));
        session.dispose();
    }

    #[test]
    fn prestart_set_host_tools_rejects_invalid_definition_without_spawning() {
        let world = TestWorld::new();
        let original = mind_host_tools();
        let mut session = world.open_session(
            SessionProfile::mind(),
            original.clone(),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);

        let error = session
            .set_host_tools(vec![json!({
                "name": "broken",
                "description": "Missing object parameters",
                "parameters": [],
            })])
            .expect_err("malformed prestart definition must be refused");
        let actual = match error {
            LaunchError::Rpc(failure) => failure,
            other => panic!("expected LaunchError::Rpc, got {other:?}"),
        };
        assert_eq!(
            actual,
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::InvalidToolDefinition {
                    reason: InvalidToolDefinitionReason::ParametersNotObject,
                },
            }
        );
        assert!(!session.is_spawned());
        assert_eq!(session.host_tools(), original.as_slice());
        assert!(
            !obs_path.exists(),
            "rejected prestart definition must not spawn"
        );
    }

    #[test]
    fn set_host_tools_after_start_sends_complete_replacement_every_call() {
        let world = TestWorld::new();
        let tools_a = mind_host_tools();
        let tools_b = drone_host_tools();
        let mut session = world.open_session(
            SessionProfile::mind(),
            tools_a.clone(),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);
        write_scenario(&session, &stateful_scenario(SessionProfile::mind()));

        session.prompt("start").expect("initial open succeeds");
        session
            .set_host_tools(tools_b.clone())
            .expect("replacement install succeeds");
        assert!(session.is_spawned());

        let observation = read_observation(&obs_path);
        let commands = control_commands(&observation);
        let set_commands: Vec<&Value> = commands
            .iter()
            .filter(|command| command["type"] == "set_host_tools")
            .collect();
        assert_eq!(set_commands.len(), 2);
        assert_eq!(set_commands[0]["tools"], Value::Array(tools_a));
        assert_eq!(set_commands[1]["tools"], Value::Array(tools_b));
        assert_eq!(
            commands
                .iter()
                .filter(|command| command["type"] == "get_state")
                .count(),
            3
        );
        session.dispose();
    }

    #[test]
    fn poststart_set_host_tools_rejects_invalid_definition_without_sending_or_mutating() {
        let world = TestWorld::new();
        let original = mind_host_tools();
        let mut session = world.open_session(
            SessionProfile::mind(),
            original.clone(),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);
        write_scenario(&session, &stateful_scenario(SessionProfile::mind()));
        session.prompt("start").expect("initial open succeeds");

        let error = session
            .set_host_tools(vec![json!({
                "name": "broken",
                "parameters": {"type": "object"},
            })])
            .expect_err("malformed poststart definition must be refused");
        let actual = match error {
            LaunchError::Rpc(failure) => failure,
            other => panic!("expected LaunchError::Rpc, got {other:?}"),
        };
        assert_eq!(
            actual,
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::InvalidToolDefinition {
                    reason: InvalidToolDefinitionReason::MissingDescription,
                },
            }
        );
        assert!(session.is_spawned());
        assert_eq!(session.host_tools(), original.as_slice());
        let observation = read_observation(&obs_path);
        let set_commands = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "set_host_tools")
            .count();
        assert_eq!(
            set_commands, 1,
            "rejected poststart definition must not be sent to the child"
        );
        session.dispose();
    }

    #[test]
    fn set_host_tools_replacement_failure_disposes_child_fail_closed() {
        let world = TestWorld::new();
        let tools_a = mind_host_tools();
        let ghost_tool = json!({
            "name": "ghost_tool",
            "description": "Omitted by the stand-in surface",
            "parameters": {"type": "object"},
        });
        let tools_c = vec![ghost_tool, tools_a[0].clone()];
        let mut session = world.open_session(SessionProfile::mind(), tools_a, RpcLimits::default());
        let obs_path = observation_path(&session);
        write_scenario(
            &session,
            &json!({
                "getState": {
                    "statefulTools": true,
                    "builtinTools": [],
                    "omitHostTools": ["ghost_tool"],
                },
            }),
        );

        session
            .prompt("start")
            .expect("initial open succeeds without ghost tool");
        let error = session
            .set_host_tools(tools_c.clone())
            .expect_err("replacement verification must fail closed");
        let actual = match error {
            LaunchError::Rpc(failure) => failure,
            other => panic!("expected LaunchError::Rpc, got {other:?}"),
        };
        assert_eq!(
            actual,
            RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::MissingTool {
                    name: "ghost_tool".to_string(),
                },
            }
        );
        let observation = assert_disposed(&session, &obs_path);
        let set_commands: Vec<&Value> = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "set_host_tools")
            .collect();
        assert_eq!(set_commands.len(), 2);
        assert_eq!(set_commands[1]["tools"], Value::Array(tools_c));
    }

    #[test]
    fn control_command_refusals_fail_closed_with_typed_protocol_error() {
        let cases = [
            (
                json!({
                    "negotiate": {"reply": "success"},
                    "getState": {
                        "reply": "refuse",
                        "statefulTools": true,
                        "builtinTools": [],
                    },
                }),
                "get_state",
            ),
            (
                json!({
                    "negotiate": {"reply": "success"},
                    "getState": {"statefulTools": true, "builtinTools": []},
                    "setHostTools": {"reply": "refuse"},
                }),
                "set_host_tools",
            ),
        ];
        for (scenario, command) in cases {
            let world = TestWorld::new();
            let mut session = world.open_session(
                SessionProfile::mind(),
                mind_host_tools(),
                RpcLimits::default(),
            );
            let obs_path = observation_path(&session);
            write_scenario(&session, &scenario);

            expect_open_failure(
                &mut session,
                &obs_path,
                RpcFailure::Protocol {
                    failure: ProtocolFailure::ControlRefused { command },
                },
            );
        }
    }

    #[test]
    fn invalid_host_tool_definitions_fail_closed_without_spawning() {
        let cases = [
            (
                "non-object definition",
                vec![json!("not-an-object")],
                InvalidToolDefinitionReason::NotObject,
            ),
            (
                "missing name",
                vec![json!({"description": "missing name", "parameters": {}})],
                InvalidToolDefinitionReason::MissingName,
            ),
            (
                "non-string name",
                vec![json!({"name": 7, "description": "bad name", "parameters": {}})],
                InvalidToolDefinitionReason::NameNotString,
            ),
            (
                "empty name",
                vec![json!({"name": "", "description": "empty name", "parameters": {}})],
                InvalidToolDefinitionReason::EmptyName,
            ),
            (
                "duplicate name",
                vec![
                    json!({"name": "dup", "description": "one", "parameters": {}}),
                    json!({"name": "dup", "description": "two", "parameters": {}}),
                ],
                InvalidToolDefinitionReason::DuplicateName {
                    name: "dup".to_string(),
                },
            ),
            (
                "missing description",
                vec![json!({"name": "tool", "parameters": {}})],
                InvalidToolDefinitionReason::MissingDescription,
            ),
            (
                "non-string description",
                vec![json!({"name": "tool", "description": 9, "parameters": {}})],
                InvalidToolDefinitionReason::DescriptionNotString,
            ),
            (
                "missing parameters",
                vec![json!({"name": "tool", "description": "no schema"})],
                InvalidToolDefinitionReason::MissingParameters,
            ),
            (
                "non-object parameters",
                vec![json!({"name": "tool", "description": "bad schema", "parameters": []})],
                InvalidToolDefinitionReason::ParametersNotObject,
            ),
        ];
        for (label, host_tools, expected_reason) in cases {
            let world = TestWorld::new();
            let error = world
                .open(SessionProfile::mind(), host_tools, RpcLimits::default())
                .err()
                .expect("invalid definition must be refused");
            match error {
                LaunchError::Rpc(RpcFailure::CapabilityMismatch {
                    detail: CapabilityMismatchDetail::InvalidToolDefinition { reason },
                }) => assert_eq!(reason, expected_reason, "{label}"),
                other => panic!("{label}: expected invalid definition refusal, got {other:?}"),
            }
            assert!(
                !world.tessik_home().exists(),
                "{label}: validation must run before preparing files"
            );
        }
    }
}
