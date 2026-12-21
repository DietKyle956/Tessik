//! Real-spawn acceptance tests for TES-65 Session open handshake, host tool
//! surface verification, lazy spawn, and whole-map tool replacement.
//!
//! These tests drive the public `Session` handle against the real
//! `tessik-omp-standin` child over pipes and never spawn OMP.

#[cfg(unix)]
mod unix {
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use tessik_agent::launch::{
        HostEnvironment, LaunchError, SessionModel, SessionProfile, SessionRequest,
    };
    use tessik_agent::omp::VerifiedOmpBinary;
    use tessik_agent::rpc::error::{
        CapabilityMismatchDetail, HandshakeStage, ProtocolFailure, RpcFailure,
    };
    use tessik_agent::rpc::limits::RpcLimits;
    use tessik_agent::rpc::schema::canonical_schema_hash;
    use tessik_agent::session::{Session, SessionState, SessionTrigger};
    use tessik_contract::Provider;
    use tessik_core::keychain::{Keychain, KeychainError};
    use tessik_core::secret::Secret;

    const STANDIN_PATH: &str = env!("CARGO_BIN_EXE_tessik-omp-standin");
    const OMP_VERSION: &str = "18.12.6";
    const SENTINEL_KEY: &str = "sk-session-open-sentinel-7a3f9c2e1b";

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
                .ok_or(KeychainError::Load)
        }

        fn delete(&self, _account: &str) -> Result<(), KeychainError> {
            Ok(())
        }
    }

    fn binary() -> VerifiedOmpBinary {
        VerifiedOmpBinary {
            path: PathBuf::from(STANDIN_PATH),
            version: OMP_VERSION.to_string(),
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

    fn open_session<'a>(
        dir: &tempfile::TempDir,
        profile: SessionProfile,
        host_tools: Vec<Value>,
        limits: RpcLimits,
        keychain: &'a FakeKeychain,
    ) -> Session<'a> {
        let tessik_home = dir.path().join("tessik-state");
        let worktree = dir.path().join("worktree");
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
        Session::open(
            request,
            host_environment(),
            binary(),
            keychain,
            host_tools,
            limits,
        )
        .expect("open session")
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
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(bytes) = fs::read(path)
                && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
            {
                return value;
            }
            assert!(
                Instant::now() < deadline,
                "observation file was not written: {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn control_commands(observation: &Value) -> &Vec<Value> {
        observation["lifecycle"]["controlCommands"]
            .as_array()
            .expect("controlCommands array")
    }

    #[test]
    fn mind_open_handshake_is_lazy_and_sends_complete_host_tool_definitions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let tools = mind_host_tools();
        let mut session = open_session(
            &dir,
            SessionProfile::mind(),
            tools.clone(),
            RpcLimits::default(),
            &keychain,
        );
        let obs_path = observation_path(&session);
        write_scenario(&session, &stateful_scenario(SessionProfile::mind()));

        // Opening or consulting the Session must not spawn a child.
        assert_eq!(session.state(), SessionState::Prepared);
        assert!(!session.is_spawned());
        assert!(session.connection().is_none());
        assert_eq!(session.host_tools(), tools.as_slice());
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            !obs_path.exists(),
            "session spawn must be lazy until first trigger"
        );

        session
            .ensure_started(SessionTrigger::Prompt)
            .expect("mind open handshake succeeds");
        assert!(session.is_spawned());
        assert_eq!(session.state(), SessionState::Started);

        let observation = read_observation(&obs_path);
        let commands = control_commands(&observation);
        let types: Vec<&str> = commands
            .iter()
            .filter_map(|command| command["type"].as_str())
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
        assert!(
            commands.iter().all(|command| command["type"] != "prompt"),
            "no prompt command may be sent during TES-65 open"
        );

        session.dispose();
        assert!(!session.is_spawned());
    }

    #[test]
    fn drone_open_handshake_succeeds_with_exact_builtins_and_dispatch_trigger() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let tools = drone_host_tools();
        let mut session = open_session(
            &dir,
            SessionProfile::drone(),
            tools.clone(),
            RpcLimits::default(),
            &keychain,
        );
        let obs_path = observation_path(&session);
        write_scenario(&session, &stateful_scenario(SessionProfile::drone()));

        assert!(!session.is_spawned());
        assert!(!obs_path.exists());

        session
            .ensure_started(SessionTrigger::Dispatch)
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

    fn wait_pid_dead(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while pid_alive(pid) {
            assert!(
                Instant::now() < deadline,
                "child pid {pid} stayed alive after fail-closed disposal"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn assert_disposed_without_prompt(session: &Session<'_>, obs_path: &Path) -> Value {
        assert!(!session.is_spawned());
        assert_eq!(session.state(), SessionState::Prepared);
        let observation = read_observation(obs_path);
        let pid = u32::try_from(observation["pid"].as_u64().expect("observation pid"))
            .expect("pid fits u32");
        wait_pid_dead(pid);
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
            .ensure_started(SessionTrigger::Prompt)
            .expect_err("open handshake must fail closed");
        let actual = match error {
            LaunchError::Rpc(failure) => failure,
            other => panic!("expected LaunchError::Rpc, got {other:?}"),
        };
        assert_eq!(actual, expected);
        assert_disposed_without_prompt(session, obs_path)
    }

    #[test]
    fn missing_host_tool_after_install_fails_closed_and_disposes_child() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let tools = mind_host_tools();
        let mut session = open_session(
            &dir,
            SessionProfile::mind(),
            tools,
            RpcLimits::default(),
            &keychain,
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
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let mut session = open_session(
            &dir,
            SessionProfile::mind(),
            mind_host_tools(),
            RpcLimits::default(),
            &keychain,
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
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let tools = mind_host_tools();
        let expected: Vec<String> = tools
            .iter()
            .map(|tool| tool["name"].as_str().expect("name").to_string())
            .collect();
        let mut actual = expected.clone();
        actual.swap(0, 1);
        let mut session = open_session(
            &dir,
            SessionProfile::mind(),
            tools,
            RpcLimits::default(),
            &keychain,
        );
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
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let tools = mind_host_tools();
        let expected_hash = canonical_schema_hash(&tools[1]);
        let wrong_hash =
            "0000000000000000000000000000000000000000000000000000000000000000".to_string();
        let mut session = open_session(
            &dir,
            SessionProfile::mind(),
            tools,
            RpcLimits::default(),
            &keychain,
        );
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
    fn protocol_refusal_fails_closed_with_typed_protocol_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let mut session = open_session(
            &dir,
            SessionProfile::mind(),
            mind_host_tools(),
            RpcLimits::default(),
            &keychain,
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
            let dir = tempfile::tempdir().expect("tempdir");
            let keychain = FakeKeychain::new();
            let mut session = open_session(
                &dir,
                SessionProfile::mind(),
                mind_host_tools(),
                RpcLimits::default(),
                &keychain,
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
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let limits = RpcLimits {
            ready_timeout: Duration::from_millis(60),
            ..RpcLimits::default()
        };
        let mut session = open_session(
            &dir,
            SessionProfile::mind(),
            mind_host_tools(),
            limits,
            &keychain,
        );
        let obs_path = observation_path(&session);
        write_scenario(&session, &json!({"emitReady": false}));

        expect_open_failure(
            &mut session,
            &obs_path,
            RpcFailure::HandshakeTimeout {
                stage: HandshakeStage::Ready,
                timeout: Duration::from_millis(60),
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
            let dir = tempfile::tempdir().expect("tempdir");
            let keychain = FakeKeychain::new();
            let control_timeout = Duration::from_millis(60);
            let limits = RpcLimits {
                control_command_timeout: control_timeout,
                ..RpcLimits::default()
            };
            let mut session = open_session(
                &dir,
                SessionProfile::mind(),
                mind_host_tools(),
                limits,
                &keychain,
            );
            let obs_path = observation_path(&session);
            write_scenario(&session, &scenario);

            expect_open_failure(
                &mut session,
                &obs_path,
                RpcFailure::HandshakeTimeout {
                    stage,
                    timeout: control_timeout,
                },
            );
        }
    }

    #[test]
    fn repeated_triggers_reuse_one_verified_child_without_respawning() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let mut session = open_session(
            &dir,
            SessionProfile::mind(),
            mind_host_tools(),
            RpcLimits::default(),
            &keychain,
        );
        let obs_path = observation_path(&session);
        write_scenario(&session, &stateful_scenario(SessionProfile::mind()));

        session
            .ensure_started(SessionTrigger::Prompt)
            .expect("first trigger starts session");
        let first = session.connection().expect("connection") as *const _;
        session
            .ensure_started(SessionTrigger::Dispatch)
            .expect("second trigger reuses connection");
        let second = session.connection().expect("connection") as *const _;
        assert_eq!(first, second);

        let observation = read_observation(&obs_path);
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
        assert_eq!(count("prompt"), 0);

        session.dispose();
        assert!(!session.is_spawned());
    }

    #[test]
    fn prestart_set_host_tools_replaces_stored_set_without_spawning() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let initial_tools = mind_host_tools();
        let replacement = drone_host_tools();
        let mut session = open_session(
            &dir,
            SessionProfile::mind(),
            initial_tools,
            RpcLimits::default(),
            &keychain,
        );
        let obs_path = observation_path(&session);

        session
            .set_host_tools(replacement.clone())
            .expect("prestart replacement stores definitions");
        assert!(!session.is_spawned());
        assert_eq!(session.host_tools(), replacement.as_slice());
        std::thread::sleep(Duration::from_millis(100));
        assert!(!obs_path.exists(), "prestart replacement must not spawn");

        write_scenario(&session, &stateful_scenario(SessionProfile::mind()));
        session
            .ensure_started(SessionTrigger::Prompt)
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
    fn set_host_tools_after_start_sends_complete_replacement_every_call() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let tools_a = mind_host_tools();
        let tools_b = drone_host_tools();
        let mut session = open_session(
            &dir,
            SessionProfile::mind(),
            tools_a.clone(),
            RpcLimits::default(),
            &keychain,
        );
        let obs_path = observation_path(&session);
        write_scenario(&session, &stateful_scenario(SessionProfile::mind()));

        session
            .ensure_started(SessionTrigger::Prompt)
            .expect("initial open succeeds");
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
    fn set_host_tools_replacement_failure_disposes_child_fail_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let tools_a = mind_host_tools();
        let ghost_tool = json!({
            "name": "ghost_tool",
            "description": "Omitted by the stand-in surface",
            "parameters": {"type": "object"},
        });
        let tools_c = vec![ghost_tool, tools_a[0].clone()];
        let mut session = open_session(
            &dir,
            SessionProfile::mind(),
            tools_a,
            RpcLimits::default(),
            &keychain,
        );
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
            .ensure_started(SessionTrigger::Prompt)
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
        let observation = assert_disposed_without_prompt(&session, &obs_path);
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
            let dir = tempfile::tempdir().expect("tempdir");
            let keychain = FakeKeychain::new();
            let mut session = open_session(
                &dir,
                SessionProfile::mind(),
                mind_host_tools(),
                RpcLimits::default(),
                &keychain,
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
        let dir = tempfile::tempdir().expect("tempdir");
        let keychain = FakeKeychain::new();
        let tessik_home = dir.path().join("tessik-state");
        let request = SessionRequest::new(
            &tessik_home,
            "invalid-tools",
            SessionProfile::mind(),
            test_model(),
            "system prompt",
            None,
        );
        let error = Session::open(
            request,
            host_environment(),
            binary(),
            &keychain,
            vec![json!({"description": "missing name"})],
            RpcLimits::default(),
        )
        .err()
        .expect("invalid definition must be refused");
        assert!(matches!(
            error,
            LaunchError::Rpc(RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::InvalidDefinition { .. },
            })
        ));
        assert!(!tessik_home.exists());
    }
}
