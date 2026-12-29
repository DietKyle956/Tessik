//! End-to-end Session command surface tests through the real
//! `tessik-omp-standin` child over pipes.
//!
//! Every test drives only the public `Session` handle: prompt, steer,
//! follow_up, abort, compact, set_model, set_thinking_level, subscribe,
//! next_event, status, model, and dispose/dispose_gracefully.

mod common;

#[cfg(unix)]
mod unix {
    use std::collections::{BTreeMap, HashSet};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use crate::common::{CONTRACT_EVENT_TYPES, NoopHandler, RAW_ONLY_FRAME_TYPES};
    use serde_json::{Value, json};
    use tessik_agent::SessionTargetOutcome;
    use tessik_agent::launch::{
        HostEnvironment, LaunchError, LaunchPlan, SessionModel, SessionProfile, SessionRequest,
    };
    use tessik_agent::omp::{OmpCapabilities, VerifiedOmpBinary};
    use tessik_agent::rpc::connection::{DisposeOptions, DisposeTiming};
    use tessik_agent::rpc::error::{CommandKind, RpcFailure};
    use tessik_agent::rpc::limits::RpcLimits;
    use tessik_agent::session::{
        Session, SessionCommandError, SessionEventError, SessionState, SteerOutcome,
    };
    use tessik_contract::{
        ModelRole, ModelRoleOverrides, Provider, RoleAssignment, SessionEvent, SessionStatusState,
        ThinkingLevel,
    };
    use tessik_core::keychain::{Keychain, KeychainError};
    use tessik_core::secret::Secret;
    use tessik_core::{HostToolScope, SessionTarget, resolve_session_target};

    const STANDIN_PATH: &str = env!("CARGO_BIN_EXE_tessik-omp-standin");
    const OMP_VERSION: &str = "18.12.6";
    const SENTINEL_KEY: &str = "sk-session-commands-sentinel-7a3f9c2e";
    /// Known-good SHA-256 hex digest of [`SENTINEL_KEY`] bytes, computed
    /// independently of the crate under test so the environment assertion
    /// proves the injected value without echoing the secret.
    const SENTINEL_KEY_SHA256: &str =
        "5026bf63626a8ae7adcbebbcd50f1a7490c38c64894e93a0e4344f3d814a0bb1";
    /// Replacement key value used to prove a removed key is never reused and
    /// a restored key is injected afresh.
    const RESTORED_KEY: &str = "sk-session-commands-restored-c92e5a1b";
    /// Known-good SHA-256 hex digest of [`RESTORED_KEY`] bytes.
    const RESTORED_KEY_SHA256: &str =
        "092907c0b945267afb2f56f5ab9d56925131859d11747e4fc513483e7e3b922d";
    const EVENT_TIMEOUT: Duration = Duration::from_secs(5);

    struct FakeKeychain {
        entries: Mutex<BTreeMap<String, Secret>>,
        unavailable: Mutex<HashSet<String>>,
        load_failures: Mutex<HashSet<String>>,
    }

    impl FakeKeychain {
        fn new() -> Self {
            let mut entries = BTreeMap::new();
            entries.insert("deepseek".to_string(), Secret::new(SENTINEL_KEY));
            entries.insert(
                "zai".to_string(),
                Secret::new("sk-zai-session-commands-sentinel"),
            );
            Self {
                entries: Mutex::new(entries),
                unavailable: Mutex::new(HashSet::new()),
                load_failures: Mutex::new(HashSet::new()),
            }
        }

        fn remove(&self, account: &str) {
            self.entries
                .lock()
                .expect("keychain entries")
                .remove(account);
        }

        fn put(&self, account: &str, secret: Secret) {
            self.entries
                .lock()
                .expect("keychain entries")
                .insert(account.to_string(), secret);
        }

        fn set_unavailable(&self, account: &str, unavailable: bool) {
            let mut accounts = self.unavailable.lock().expect("keychain unavailable");
            if unavailable {
                accounts.insert(account.to_string());
            } else {
                accounts.remove(account);
            }
        }

        fn set_load_failure(&self, account: &str, failing: bool) {
            let mut accounts = self.load_failures.lock().expect("keychain load failures");
            if failing {
                accounts.insert(account.to_string());
            } else {
                accounts.remove(account);
            }
        }
    }

    impl Keychain for FakeKeychain {
        fn store(&self, _account: &str, _secret: &Secret) -> Result<(), KeychainError> {
            Ok(())
        }

        fn load(&self, account: &str) -> Result<Secret, KeychainError> {
            if self
                .unavailable
                .lock()
                .expect("keychain unavailable")
                .contains(account)
            {
                return Err(KeychainError::Unavailable);
            }
            if self
                .load_failures
                .lock()
                .expect("keychain load failures")
                .contains(account)
            {
                return Err(KeychainError::Load);
            }
            self.entries
                .lock()
                .expect("keychain entries")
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

        fn open(&self, native_mid_turn_steering: bool) -> Session<'_> {
            self.open_with(
                "session-commands",
                SessionProfile::mind(),
                SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").expect("model"),
                None,
                native_mid_turn_steering,
            )
        }

        fn open_with(
            &self,
            session_id: &str,
            profile: SessionProfile,
            model: SessionModel,
            drone_cwd: Option<&Path>,
            native_mid_turn_steering: bool,
        ) -> Session<'_> {
            let tessik_home = self.tessik_home();
            let request = SessionRequest::new(
                &tessik_home,
                session_id,
                profile,
                model,
                "system prompt",
                drone_cwd,
            );
            let scope = if profile.is_mind() {
                HostToolScope::Mind
            } else {
                HostToolScope::Drone {
                    task_id: "task-commands".to_string(),
                    drone_id: "drone-commands".to_string(),
                }
            };
            Session::open(
                request,
                HostEnvironment::new(
                    "Command Author",
                    "command@example.test",
                    "Command Committer",
                ),
                VerifiedOmpBinary {
                    path: PathBuf::from(STANDIN_PATH),
                    version: OMP_VERSION.to_string(),
                    capabilities: OmpCapabilities {
                        native_mid_turn_steering,
                    },
                },
                &self.keychain,
                Vec::new(),
                Arc::new(NoopHandler { scope }),
                self.store.clone(),
                RpcLimits::default(),
            )
            .expect("open session")
        }
    }

    fn base_scenario() -> Value {
        json!({
            "getState": {
                "statefulTools": true,
                "builtinTools": [],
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

    fn command_types(observation: &Value) -> Vec<String> {
        control_commands(observation)
            .iter()
            .filter_map(|command| command["type"].as_str().map(str::to_owned))
            .collect()
    }

    fn emit(frame: Value) -> Value {
        json!({"op": "emit", "frame": frame})
    }

    fn expected(value: Value) -> SessionEvent {
        serde_json::from_value(value).expect("expected contract event literal")
    }

    fn assert_clean_event(event: &SessionEvent) {
        let value = serde_json::to_value(event).expect("serialize event");
        let event_type = value
            .get("type")
            .and_then(Value::as_str)
            .expect("event type string");
        assert!(
            CONTRACT_EVENT_TYPES.contains(&event_type),
            "unexpected event type: {event_type}"
        );
        assert!(
            event_type == "session_snapshot" || !RAW_ONLY_FRAME_TYPES.contains(&event_type),
            "raw frame type leaked into event: {event_type}"
        );
    }

    fn next_checked(session: &mut Session<'_>) -> SessionEvent {
        let event = session.next_event(EVENT_TIMEOUT).expect("next event");
        assert_clean_event(&event);
        event
    }

    fn busy_event() -> SessionEvent {
        expected(json!({
            "type": "session_status",
            "content": {"state": "busy"},
        }))
    }

    fn idle_event() -> SessionEvent {
        expected(json!({
            "type": "session_status",
            "content": {"state": "idle"},
        }))
    }

    fn status_event(state: &str) -> SessionEvent {
        expected(json!({
            "type": "session_status",
            "content": {"state": state},
        }))
    }

    fn target(provider: Provider, model_id: &str, thinking_level: ThinkingLevel) -> SessionTarget {
        SessionTarget {
            provider,
            model_id: model_id.to_string(),
            thinking_level,
        }
    }

    fn transcript_events(session: &Session<'_>) -> Vec<Value> {
        let path = session.prepared().paths().transcript_path.clone();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(error) => panic!("failed to read transcript {}: {error}", path.display()),
        };
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("transcript line JSON"))
            .collect()
    }

    fn transcript_model_changed(session: &Session<'_>) -> Vec<Value> {
        transcript_events(session)
            .into_iter()
            .filter(|event| event["type"] == "model_changed")
            .map(|event| event["content"].clone())
            .collect()
    }

    fn expect_no_event(session: &mut Session<'_>) {
        let result = session.next_event(Duration::from_millis(150));
        assert!(
            matches!(result, Err(SessionEventError::Timeout { .. })),
            "expected no queued event, got {result:?}"
        );
    }

    fn observation_pid(observation: &Value) -> u32 {
        u32::try_from(observation["pid"].as_u64().expect("observation pid")).expect("pid fits u32")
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

    fn wait_for_dead(pid: u32, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if !pid_alive(pid) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn single_native_file(session: &Session<'_>) -> PathBuf {
        let dir = session.prepared().paths().native_session_dir.clone();
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)
            .expect("read native session dir")
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
            .filter(|path| path.is_file())
            .collect();
        files.sort();
        assert_eq!(
            files.len(),
            1,
            "expected exactly one native session file in {}: {files:?}",
            dir.display()
        );
        files.remove(0)
    }

    fn env_key_names(observation: &Value) -> Vec<&str> {
        observation["envKeys"]
            .as_array()
            .expect("envKeys array")
            .iter()
            .filter_map(Value::as_str)
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_resolved_role_session(
        world: &TestWorld,
        session_id: &str,
        role: ModelRole,
        profile: SessionProfile,
        worktree: Option<&Path>,
        overrides: &ModelRoleOverrides,
        expected: &SessionTarget,
    ) {
        let resolved = resolve_session_target(role, overrides).expect("resolve role target");
        assert_eq!(&resolved, expected, "resolved target for {role:?}");
        let model = SessionModel::new(
            resolved.provider,
            &resolved.model_id,
            resolved.thinking_level.as_str(),
        )
        .expect("resolved Session model");
        let mut session = world.open_with(session_id, profile, model, worktree, true);
        let obs_path = observation_path(&session);
        let builtin = if profile.is_mind() {
            json!([])
        } else {
            json!([
                {"name": "read"},
                {"name": "bash"},
                {"name": "edit"},
                {"name": "write"},
            ])
        };
        let scenario = json!({
            "getState": {
                "statefulTools": true,
                "builtinTools": builtin,
            },
            "onCommand": {
                "prompt": [
                    emit(json!({"type": "turn_start"})),
                    emit(json!({"type": "turn_end"})),
                ],
            },
        });
        write_scenario(&session, &scenario);
        session.prompt("spawn").expect("role session starts");

        let observation = read_observation(&obs_path);
        let provider_cli = match expected.provider {
            Provider::Deepseek => "deepseek",
            Provider::Zai => "zai",
            Provider::LocalJev => panic!("LocalJev has no OMP Session"),
        };
        let selector = format!("{provider_cli}/{}", expected.model_id);
        assert_eq!(
            observation["flags"]["model"].as_str(),
            Some(selector.as_str())
        );
        assert_eq!(
            observation["flags"]["thinking"].as_str(),
            Some(expected.thinking_level.as_str())
        );
        let argv: Vec<&str> = observation["argv"]
            .as_array()
            .expect("argv array")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let flag_value = |name: &str| {
            let index = argv
                .iter()
                .position(|arg| *arg == name)
                .unwrap_or_else(|| panic!("missing {name} in {argv:?}"));
            argv[index + 1]
        };
        assert_eq!(flag_value("--model"), selector.as_str());
        assert_eq!(flag_value("--thinking"), expected.thinking_level.as_str());
        if profile.is_mind() {
            assert!(argv.contains(&"--no-tools"));
        } else {
            assert_eq!(flag_value("--tools"), "read,bash,edit,write");
        }
        for arg in &argv {
            assert!(!arg.contains(SENTINEL_KEY));
            assert!(!arg.contains("sk-zai-session-commands-sentinel"));
        }

        let (active_env, other_env) = match expected.provider {
            Provider::Deepseek => ("DEEPSEEK_API_KEY", "ZAI_API_KEY"),
            Provider::Zai => ("ZAI_API_KEY", "DEEPSEEK_API_KEY"),
            Provider::LocalJev => panic!("LocalJev has no OMP Session"),
        };
        let env_keys = env_key_names(&observation);
        assert!(
            env_keys.contains(&active_env),
            "missing {active_env}: {env_keys:?}"
        );
        assert!(
            !env_keys.contains(&other_env),
            "other provider key leaked: {env_keys:?}"
        );
        let overlay = session.prepared().overlay();
        assert!(
            overlay
                .model_roles
                .values()
                .all(|role_selector| role_selector == &selector),
            "helper roles must pin to {selector}: {:?}",
            overlay.model_roles
        );
        assert!(!overlay.retry_enabled);
        assert!(!overlay.retry_model_fallback);
        assert_eq!(overlay.compaction_threshold_tokens, 250_000);

        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());
        session.dispose();
    }

    #[test]
    fn new_session_spawn_missing_or_unavailable_key_surfaces_auth_missing_without_spawn() {
        fn missing(keychain: &FakeKeychain) {
            keychain.remove("deepseek");
        }
        fn unavailable(keychain: &FakeKeychain) {
            keychain.set_unavailable("deepseek", true);
        }
        for (label, configure) in [
            ("missing", missing as fn(&FakeKeychain)),
            ("unavailable", unavailable as fn(&FakeKeychain)),
        ] {
            let world = TestWorld::new();
            configure(&world.keychain);
            let mut session = world.open(true);
            let obs_path = observation_path(&session);

            let error = session
                .prompt("start")
                .expect_err("spawn must fail before any provider request");
            assert_eq!(
                error,
                SessionCommandError::AuthMissing {
                    provider: Provider::Deepseek,
                },
                "{label}"
            );
            assert!(!error.to_string().contains(SENTINEL_KEY), "{label}");
            assert!(!session.is_spawned(), "{label}");
            assert_eq!(session.state(), SessionState::Prepared, "{label}");
            assert_eq!(
                session.model().provider,
                Provider::Deepseek,
                "{label} must not switch providers"
            );
            assert!(
                !obs_path.exists(),
                "{label} key must fail before spawning the child"
            );
        }
    }

    #[test]
    fn keychain_failure_during_spawn_stays_a_launch_error() {
        let world = TestWorld::new();
        world.keychain.set_load_failure("deepseek", true);
        let mut session = world.open(true);
        let obs_path = observation_path(&session);

        let error = session
            .prompt("start")
            .expect_err("keychain failure is distinct from auth_missing");
        assert_eq!(
            error,
            SessionCommandError::Launch(LaunchError::KeychainFailure {
                provider: Provider::Deepseek,
                error: KeychainError::Load,
            })
        );
        assert!(!session.is_spawned());
        assert!(!obs_path.exists());
    }

    #[test]
    fn prompt_sends_message_and_streams_typed_normalized_events() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-user-1",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "Please inspect the repo"}],
                    },
                })),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-assistant-1",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "Inspecting now."}],
                        "stopReason": "stop",
                    },
                })),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);

        session
            .prompt("Please inspect the repo")
            .expect("prompt is accepted");
        assert_eq!(session.status(), SessionStatusState::Idle);

        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(session.status(), SessionStatusState::Busy);
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "user_message",
                "content": {
                    "messageId": "msg-user-1",
                    "text": "Please inspect the repo",
                    "steering": false,
                },
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "assistant_message",
                "content": {
                    "messageId": "msg-assistant-1",
                    "blocks": [
                        {"type": "text", "content": {"text": "Inspecting now."}},
                    ],
                    "stopReason": "stop",
                },
            }))
        );
        assert_eq!(next_checked(&mut session), idle_event());
        assert_eq!(session.status(), SessionStatusState::Idle);

        let observation = read_observation(&obs_path);
        let prompts: Vec<&Value> = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "prompt")
            .collect();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0]["message"], "Please inspect the repo");
        assert!(observation["lifecycle"]["ready"].is_object());

        session.dispose();
    }

    #[test]
    fn empty_or_whitespace_messages_are_rejected_before_spawn() {
        for message in ["", "   ", "\t\n"] {
            let world = TestWorld::new();
            let mut session = world.open(true);
            let obs_path = observation_path(&session);

            assert_eq!(
                session.prompt(message),
                Err(SessionCommandError::InvalidMessage)
            );
            assert_eq!(
                session.steer(message),
                Err(SessionCommandError::InvalidMessage)
            );
            assert_eq!(
                session.follow_up(message),
                Err(SessionCommandError::InvalidMessage)
            );
            assert!(!session.is_spawned());
            assert_eq!(session.state(), SessionState::Prepared);
            assert!(!obs_path.exists());
        }
    }

    #[test]
    fn steer_with_native_capability_sends_steer_and_returns_live_steered() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["steer"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "steer": [
                emit(json!({
                    "type": "queue_update",
                    "steering": [],
                    "followUp": [],
                    "liveSteered": 1,
                })),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        assert_eq!(
            session.steer("live steer message"),
            Ok(SteerOutcome::LiveSteered)
        );

        let observation = read_observation(&obs_path);
        let commands = control_commands(&observation);
        let steers: Vec<&Value> = commands
            .iter()
            .filter(|command| command["type"] == "steer")
            .collect();
        assert_eq!(steers.len(), 1);
        assert_eq!(steers[0]["message"], "live steer message");
        assert!(
            commands
                .iter()
                .all(|command| command["type"] != "follow_up"),
            "native steer must not send follow_up"
        );

        let steering = next_checked(&mut session);
        assert_eq!(
            steering,
            expected(json!({
                "type": "steering_updated",
                "content": {
                    "queuedSteering": 0,
                    "queuedFollowUp": 0,
                    "liveSteered": 1,
                },
            }))
        );
        assert!(
            !serde_json::to_string(&steering)
                .expect("serialize steering")
                .contains("live steer message")
        );

        session.dispose();
    }

    #[test]
    fn steer_without_native_capability_sends_follow_up_only() {
        let world = TestWorld::new();
        let mut session = world.open(false);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["followUp"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "follow_up": [
                emit(json!({
                    "type": "queue_update",
                    "steering": [],
                    "followUp": [{"text": "queued steer message"}],
                    "liveSteered": 0,
                })),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        assert_eq!(
            session.steer("queued steer message"),
            Ok(SteerOutcome::QueuedFollowUp {
                undelivered: "queued steer message".to_string(),
            })
        );

        let observation = read_observation(&obs_path);
        let commands = control_commands(&observation);
        let follow_ups: Vec<&Value> = commands
            .iter()
            .filter(|command| command["type"] == "follow_up")
            .collect();
        assert_eq!(follow_ups.len(), 1);
        assert_eq!(follow_ups[0]["message"], "queued steer message");
        assert!(
            commands.iter().all(|command| command["type"] != "steer"),
            "native steer must never be sent when capability is false"
        );

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "steering_updated",
                "content": {
                    "queuedSteering": 0,
                    "queuedFollowUp": 1,
                    "liveSteered": 0,
                },
            }))
        );

        session.dispose();
    }

    #[test]
    fn explicit_follow_up_sends_follow_up_command() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["followUp"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "follow_up": [
                emit(json!({
                    "type": "queue_update",
                    "steering": [],
                    "followUp": [{"text": "explicit follow up"}],
                    "liveSteered": 0,
                })),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        session
            .follow_up("explicit follow up")
            .expect("follow_up is accepted");

        let observation = read_observation(&obs_path);
        let follow_ups: Vec<&Value> = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "follow_up")
            .collect();
        assert_eq!(follow_ups.len(), 1);
        assert_eq!(follow_ups[0]["message"], "explicit follow up");

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "steering_updated",
                "content": {
                    "queuedSteering": 0,
                    "queuedFollowUp": 1,
                    "liveSteered": 0,
                },
            }))
        );

        session.dispose();
    }

    #[test]
    fn capability_false_steer_and_follow_up_emit_steering_updated_without_queue_update() {
        let world = TestWorld::new();
        let mut session = world.open(false);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["followUp"] = json!({"reply": "success"});
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        assert_eq!(
            session.steer("queued steer message"),
            Ok(SteerOutcome::QueuedFollowUp {
                undelivered: "queued steer message".to_string(),
            })
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "steering_updated",
                "content": {
                    "queuedSteering": 0,
                    "queuedFollowUp": 1,
                    "liveSteered": 0,
                },
            }))
        );

        session
            .follow_up("second queued message")
            .expect("follow_up is accepted");
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "steering_updated",
                "content": {
                    "queuedSteering": 0,
                    "queuedFollowUp": 2,
                    "liveSteered": 0,
                },
            }))
        );

        let observation = read_observation(&obs_path);
        let commands = control_commands(&observation);
        assert_eq!(
            commands
                .iter()
                .filter(|command| command["type"] == "follow_up")
                .count(),
            2
        );
        assert!(
            commands.iter().all(|command| command["type"] != "steer"),
            "native steer must never be sent when capability is false"
        );

        session.dispose();
    }

    #[test]
    fn queue_update_deduplicates_identical_steering_snapshot_but_surfaces_changes() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let mut scenario = base_scenario();
        scenario["steps"] = json!([
            emit(json!({
                "type": "queue_update",
                "steering": [{"text": "one"}],
                "followUp": [],
                "liveSteered": 1,
            })),
            emit(json!({"type": "notice", "level": "info", "message": "after-first"})),
            emit(json!({
                "type": "queue_update",
                "steering": [{"text": "one"}],
                "followUp": [],
                "liveSteered": 1,
            })),
            emit(json!({"type": "notice", "level": "info", "message": "after-duplicate"})),
            emit(json!({
                "type": "queue_update",
                "steering": [{"text": "one"}],
                "followUp": [],
                "liveSteered": 2,
            })),
            emit(json!({"type": "notice", "level": "info", "message": "after-changed"})),
        ]);
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "steering_updated",
                "content": {
                    "queuedSteering": 1,
                    "queuedFollowUp": 0,
                    "liveSteered": 1,
                },
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "notice",
                "content": {"level": "info", "message": "after-first"},
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "notice",
                "content": {"level": "info", "message": "after-duplicate"},
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "steering_updated",
                "content": {
                    "queuedSteering": 1,
                    "queuedFollowUp": 0,
                    "liveSteered": 2,
                },
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "notice",
                "content": {"level": "info", "message": "after-changed"},
            }))
        );

        session.dispose();
    }

    #[test]
    fn follow_up_does_not_duplicate_identical_queue_update_snapshot() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let mut scenario = base_scenario();
        scenario["followUp"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "follow_up": [
                emit(json!({
                    "type": "queue_update",
                    "steering": [],
                    "followUp": [{"text": "explicit follow up"}],
                    "liveSteered": 0,
                })),
                emit(json!({"type": "notice", "level": "info", "message": "after-queue-update"})),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        session
            .follow_up("explicit follow up")
            .expect("follow_up is accepted");
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "steering_updated",
                "content": {
                    "queuedSteering": 0,
                    "queuedFollowUp": 1,
                    "liveSteered": 0,
                },
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "notice",
                "content": {"level": "info", "message": "after-queue-update"},
            }))
        );

        session.dispose();
    }

    #[test]
    fn steer_and_follow_up_refusals_are_typed_command_refusals() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let mut scenario = base_scenario();
        scenario["steer"] = json!({"reply": "refuse"});
        scenario["followUp"] = json!({"reply": "refuse"});
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        let error = session
            .steer("secret-steer-body-never-display")
            .expect_err("native steer refusal is typed");
        assert_eq!(
            error,
            SessionCommandError::CommandRefused {
                command: CommandKind::Steer
            }
        );
        assert!(
            !error
                .to_string()
                .contains("secret-steer-body-never-display")
        );

        let error = session
            .follow_up("secret-follow-up-body-never-display")
            .expect_err("follow_up refusal is typed");
        assert_eq!(
            error,
            SessionCommandError::CommandRefused {
                command: CommandKind::FollowUp
            }
        );
        assert!(
            !error
                .to_string()
                .contains("secret-follow-up-body-never-display")
        );

        session.dispose();
    }

    #[test]
    fn steer_without_capability_maps_follow_up_refusal_to_follow_up_command() {
        let world = TestWorld::new();
        let mut session = world.open(false);
        let mut scenario = base_scenario();
        scenario["followUp"] = json!({"reply": "refuse"});
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        let error = session
            .steer("secret-queued-body-never-display")
            .expect_err("follow_up refusal is typed");
        assert_eq!(
            error,
            SessionCommandError::CommandRefused {
                command: CommandKind::FollowUp
            }
        );
        assert!(
            !error
                .to_string()
                .contains("secret-queued-body-never-display")
        );

        session.dispose();
    }

    #[test]
    fn abort_success_returns_to_idle_through_normalized_lifecycle_events() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["abort"] = json!({"reply": "success"});
        scenario["setModel"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "prompt": [emit(json!({"type": "turn_start"}))],
            "abort": [emit(json!({"type": "prompt_result", "sessionSettled": true}))],
        });
        write_scenario(&session, &scenario);

        session.prompt("start a turn").expect("prompt accepted");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(session.status(), SessionStatusState::Busy);

        session.abort().expect("abort succeeds");
        assert_eq!(next_checked(&mut session), idle_event());
        assert_eq!(session.status(), SessionStatusState::Idle);
        session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect("abort idle event clears the in-flight prompt");

        let observation = read_observation(&obs_path);
        assert_eq!(
            command_types(&observation)
                .iter()
                .filter(|command| command.as_str() == "abort")
                .count(),
            1
        );

        session.dispose();
    }

    #[test]
    fn successful_abort_keeps_prompt_in_flight_guard_until_lifecycle_drained() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial = session.model().clone();
        let mut scenario = base_scenario();
        scenario["abort"] = json!({"reply": "success"});
        scenario["setModel"] = json!({"reply": "success"});
        scenario["setThinkingLevel"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "prompt": [emit(json!({"type": "turn_start"}))],
            "abort": [emit(json!({
                "type": "prompt_result",
                "status": "aborted",
                "sessionSettled": true,
            }))],
        });
        write_scenario(&session, &scenario);

        session.prompt("start a turn").expect("prompt accepted");
        session.abort().expect("abort succeeds");
        assert_eq!(session.status(), SessionStatusState::Idle);

        let error = session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect_err("accepted abort must not clear the in-flight prompt guard");
        assert_eq!(error, SessionCommandError::PromptInFlight);
        let error = session
            .set_thinking_level("low")
            .expect_err("accepted abort must not clear the in-flight prompt guard");
        assert_eq!(error, SessionCommandError::PromptInFlight);
        assert_eq!(session.model(), &initial);

        let observation = read_observation(&obs_path);
        let types = command_types(&observation);
        assert!(
            types
                .iter()
                .all(|kind| kind != "set_model" && kind != "set_thinking_level"),
            "residual prompt guard must refuse idle commands without wire traffic"
        );

        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());
        session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect("drained aborted lifecycle clears the in-flight prompt guard");
        session
            .set_thinking_level("low")
            .expect("drained aborted lifecycle allows thinking changes");

        session.dispose();
    }

    #[test]
    fn abort_before_start_is_a_no_op() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);

        session.abort().expect("abort before start is a no-op");
        assert!(!session.is_spawned());
        assert!(!obs_path.exists());
    }

    #[test]
    fn abort_refusal_is_a_typed_command_refusal() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["abort"] = json!({"reply": "refuse"});
        write_scenario(&session, &scenario);

        session.prompt("start").expect("started");
        let error = session.abort().expect_err("abort refusal is typed");
        assert_eq!(
            error,
            SessionCommandError::CommandRefused {
                command: CommandKind::Abort
            }
        );

        let observation = read_observation(&obs_path);
        assert_eq!(
            command_types(&observation)
                .iter()
                .filter(|command| command.as_str() == "abort")
                .count(),
            1
        );

        session.dispose();
    }

    #[test]
    fn compact_drives_compacting_compacted_and_idle_status_with_optional_instructions() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["compact"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "compact": [
                emit(json!({
                    "type": "auto_compaction_start",
                    "reason": "threshold",
                    "action": "compact",
                })),
                emit(json!({
                    "type": "auto_compaction_end",
                    "action": "compact",
                    "result": {"tokensBefore": 500, "tokensAfter": 200},
                })),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        session.compact(None).expect("compact accepted");
        assert_eq!(next_checked(&mut session), status_event("compacting"));
        assert_eq!(session.status(), SessionStatusState::Compacting);
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "context_compacted",
                "content": {
                    "reason": "threshold",
                    "action": "compact",
                    "tokensBefore": 500,
                    "tokensAfter": 200,
                },
            }))
        );
        assert_eq!(next_checked(&mut session), idle_event());
        assert_eq!(session.status(), SessionStatusState::Idle);

        let observation = read_observation(&obs_path);
        let compacts: Vec<&Value> = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "compact")
            .collect();
        assert_eq!(compacts.len(), 1);
        assert!(compacts[0].get("customInstructions").is_none());

        session
            .compact(Some("Keep the failing test output"))
            .expect("compact with custom instructions accepted");
        assert_eq!(next_checked(&mut session), status_event("compacting"));
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "context_compacted",
                "content": {
                    "reason": "threshold",
                    "action": "compact",
                    "tokensBefore": 500,
                    "tokensAfter": 200,
                },
            }))
        );
        assert_eq!(next_checked(&mut session), idle_event());
        assert_eq!(session.status(), SessionStatusState::Idle);

        let observation = read_observation(&obs_path);
        let compacts: Vec<&Value> = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "compact")
            .collect();
        assert_eq!(compacts.len(), 2);
        assert_eq!(
            compacts[1]["customInstructions"],
            "Keep the failing test output"
        );

        session.dispose();
    }

    #[test]
    fn compact_refusal_is_a_typed_command_refusal() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let mut scenario = base_scenario();
        scenario["compact"] = json!({"reply": "refuse"});
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        let error = session
            .compact(Some("secret-custom-instructions-never-display"))
            .expect_err("compact refusal is typed");
        assert_eq!(
            error,
            SessionCommandError::CommandRefused {
                command: CommandKind::Compact
            }
        );
        assert!(
            !error
                .to_string()
                .contains("secret-custom-instructions-never-display")
        );

        session.dispose();
    }

    #[test]
    fn same_provider_model_and_thinking_changes_apply_at_idle_and_stream_model_changed() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial = SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high")
            .expect("initial model");
        assert_eq!(session.model(), &initial);

        let mut scenario = base_scenario();
        scenario["setModel"] = json!({"reply": "success"});
        scenario["setThinkingLevel"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
            "set_model": [
                emit(json!({
                    "type": "model_changed",
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                })),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());

        session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect("same-provider model change applies");
        let updated_model = SessionModel::new(Provider::Deepseek, "deepseek-v4-pro", "high")
            .expect("updated model");
        assert_eq!(session.model(), &updated_model);
        assert_eq!(session.prepared().model(), &updated_model);
        let overlay_path = session.prepared().paths().overlay_path.clone();
        assert_eq!(
            fs::read_to_string(&overlay_path).expect("overlay readable"),
            session.prepared().overlay_yaml()
        );
        assert!(
            session
                .prepared()
                .overlay_yaml()
                .contains("deepseek/deepseek-v4-pro")
        );

        let observation = read_observation(&obs_path);
        let set_models: Vec<&Value> = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "set_model")
            .collect();
        assert_eq!(set_models.len(), 1);
        assert_eq!(set_models[0]["provider"], "deepseek");
        assert_eq!(set_models[0]["modelId"], "deepseek-v4-pro");

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "model_changed",
                "content": {
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "high",
                },
            }))
        );
        expect_no_event(&mut session);

        session
            .set_thinking_level("low")
            .expect("same-provider thinking change applies");
        let updated_thinking = SessionModel::new(Provider::Deepseek, "deepseek-v4-pro", "low")
            .expect("updated thinking model");
        assert_eq!(session.model(), &updated_thinking);
        assert_eq!(session.prepared().model(), &updated_thinking);

        let observation = read_observation(&obs_path);
        let thinking: Vec<&Value> = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "set_thinking_level")
            .collect();
        assert_eq!(thinking.len(), 1);
        assert_eq!(thinking[0]["level"], "low");

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "model_changed",
                "content": {
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "low",
                },
            }))
        );
        expect_no_event(&mut session);
        assert_eq!(
            transcript_model_changed(&session),
            vec![
                json!({
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "high",
                }),
                json!({
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "low",
                }),
            ]
        );

        let host = HostEnvironment::new(
            "Command Author",
            "command@example.test",
            "Command Committer",
        );
        let binary = VerifiedOmpBinary {
            path: PathBuf::from(STANDIN_PATH),
            version: OMP_VERSION.to_string(),
            capabilities: OmpCapabilities {
                native_mid_turn_steering: true,
            },
        };
        let command = LaunchPlan::with_defaults(session.prepared(), &host)
            .command(&binary, &Secret::new(SENTINEL_KEY))
            .expect("launch command builds from prepared state");
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let flag_value = |name: &str| {
            let index = args
                .iter()
                .position(|arg| arg == name)
                .unwrap_or_else(|| panic!("missing {name} in launch args"));
            args[index + 1].clone()
        };
        assert_eq!(flag_value("--model"), "deepseek/deepseek-v4-pro");
        assert_eq!(flag_value("--thinking"), "low");

        session.dispose();
    }

    #[test]
    fn apply_role_target_noop_and_unstarted_updates_prepared_without_spawn_or_event() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial_target = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::High);
        assert_eq!(
            session.apply_role_target(&initial_target),
            Ok(SessionTargetOutcome::Unchanged)
        );
        assert!(!session.is_spawned());
        assert!(!obs_path.exists());
        assert!(transcript_model_changed(&session).is_empty());

        let same_provider = target(Provider::Deepseek, "deepseek-v4-pro", ThinkingLevel::Low);
        assert_eq!(
            session.apply_role_target(&same_provider),
            Ok(SessionTargetOutcome::Applied)
        );
        let expected_model =
            SessionModel::new(Provider::Deepseek, "deepseek-v4-pro", "low").expect("model");
        assert_eq!(session.model(), &expected_model);
        assert_eq!(session.prepared().model(), &expected_model);
        assert!(
            session
                .prepared()
                .overlay_yaml()
                .contains("deepseek/deepseek-v4-pro")
        );
        assert!(!session.is_spawned());
        assert!(!obs_path.exists());
        assert!(transcript_model_changed(&session).is_empty());

        world.keychain.remove("zai");
        let provider_change = target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Medium);
        assert_eq!(
            session.apply_role_target(&provider_change),
            Ok(SessionTargetOutcome::Applied)
        );
        let expected_model =
            SessionModel::new(Provider::Zai, "glm-5.3-flashx", "medium").expect("model");
        assert_eq!(session.model(), &expected_model);
        assert_eq!(session.prepared().model(), &expected_model);
        assert!(
            session
                .prepared()
                .overlay_yaml()
                .contains("zai/glm-5.3-flashx")
        );
        assert!(!session.is_spawned());
        assert!(!obs_path.exists());
        assert!(transcript_model_changed(&session).is_empty());
    }

    #[test]
    fn apply_role_target_refuses_busy_turn_then_applies_combined_same_provider_change_at_idle() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial = session.model().clone();
        let mut scenario = base_scenario();
        scenario["setModel"] = json!({"reply": "success"});
        scenario["setThinkingLevel"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                {"op": "delay", "ms": 250},
                emit(json!({"type": "turn_end"})),
            ],
            "set_model": [
                emit(json!({
                    "type": "model_changed",
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                })),
            ],
        });
        write_scenario(&session, &scenario);
        let desired = target(Provider::Deepseek, "deepseek-v4-pro", ThinkingLevel::Low);
        let provider_change = target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::High);

        session.prompt("hold").expect("prompt accepted");
        assert_eq!(
            session.apply_role_target(&desired),
            Err(SessionCommandError::PromptInFlight)
        );
        assert_eq!(
            session.apply_role_target(&provider_change),
            Err(SessionCommandError::PromptInFlight)
        );
        assert_eq!(session.model(), &initial);

        assert_eq!(next_checked(&mut session), busy_event());
        let pid_before = observation_pid(&read_observation(&obs_path));
        assert_eq!(
            session.apply_role_target(&desired),
            Err(SessionCommandError::NotIdle {
                status: SessionStatusState::Busy,
            })
        );
        assert_eq!(
            session.apply_role_target(&provider_change),
            Err(SessionCommandError::NotIdle {
                status: SessionStatusState::Busy,
            })
        );
        assert_eq!(session.model(), &initial);
        assert_eq!(
            observation_pid(&read_observation(&obs_path)),
            pid_before,
            "busy refusals must not respawn the child"
        );

        let observation = read_observation(&obs_path);
        let types = command_types(&observation);
        assert!(
            types
                .iter()
                .all(|kind| kind != "set_model" && kind != "set_thinking_level" && kind != "abort"),
            "busy refusal must not mutate, abort, or send RPCs: {types:?}"
        );

        assert_eq!(next_checked(&mut session), idle_event());
        assert_eq!(
            session.apply_role_target(&desired),
            Ok(SessionTargetOutcome::Applied)
        );
        let expected_model =
            SessionModel::new(Provider::Deepseek, "deepseek-v4-pro", "low").expect("model");
        assert_eq!(session.model(), &expected_model);
        assert_eq!(session.prepared().model(), &expected_model);

        let observation = read_observation(&obs_path);
        let set_models: Vec<&Value> = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "set_model")
            .collect();
        assert_eq!(set_models.len(), 1);
        assert_eq!(set_models[0]["modelId"], "deepseek-v4-pro");
        let thinking: Vec<&Value> = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "set_thinking_level")
            .collect();
        assert_eq!(thinking.len(), 1);
        assert_eq!(thinking[0]["level"], "low");
        let types = command_types(&observation);
        let model_index = types
            .iter()
            .position(|kind| kind == "set_model")
            .expect("set_model recorded");
        let thinking_index = types
            .iter()
            .position(|kind| kind == "set_thinking_level")
            .expect("set_thinking_level recorded");
        assert!(model_index < thinking_index);

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "model_changed",
                "content": {
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "low",
                },
            }))
        );
        expect_no_event(&mut session);
        assert_eq!(
            transcript_model_changed(&session),
            vec![json!({
                "provider": "deepseek",
                "modelId": "deepseek-v4-pro",
                "thinkingLevel": "low",
            })]
        );
    }

    #[test]
    fn apply_role_target_compensates_earlier_rpc_when_later_rpc_is_refused() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial = session.model().clone();
        let mut scenario = base_scenario();
        scenario["setModel"] = json!({"reply": "success"});
        scenario["setThinkingLevel"] = json!({"reply": "refuse"});
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());

        let desired = target(Provider::Deepseek, "deepseek-v4-pro", ThinkingLevel::Low);
        let error = session
            .apply_role_target(&desired)
            .expect_err("later RPC refused");
        assert_eq!(
            error,
            SessionCommandError::CommandRefused {
                command: CommandKind::SetThinkingLevel,
            }
        );
        assert_eq!(session.model(), &initial);
        assert_eq!(session.prepared().model(), &initial);

        let observation = read_observation(&obs_path);
        let calls: Vec<(String, String)> = control_commands(&observation)
            .iter()
            .filter_map(|command| {
                let value = match command["type"].as_str()? {
                    "set_model" => command["modelId"].as_str()?,
                    "set_thinking_level" => command["level"].as_str()?,
                    _ => return None,
                };
                Some((command["type"].as_str()?.to_string(), value.to_string()))
            })
            .collect();
        assert_eq!(
            calls,
            vec![
                ("set_model".to_string(), "deepseek-v4-pro".to_string()),
                ("set_thinking_level".to_string(), "low".to_string()),
                ("set_model".to_string(), "deepseek-v4-flash".to_string()),
            ]
        );
        expect_no_event(&mut session);
        assert!(transcript_model_changed(&session).is_empty());
    }

    #[test]
    fn matching_model_changed_echo_is_suppressed_once_then_identical_frame_emits() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let mut scenario = base_scenario();
        scenario["setModel"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
            "set_model": [
                emit(json!({
                    "type": "model_changed",
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                })),
                emit(json!({
                    "type": "model_changed",
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                })),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());

        session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect("model change applies");
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "model_changed",
                "content": {
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "high",
                },
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "model_changed",
                "content": {"provider": "deepseek", "modelId": "deepseek-v4-pro"},
            }))
        );
        expect_no_event(&mut session);
        assert_eq!(
            transcript_model_changed(&session),
            vec![
                json!({
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "high",
                }),
                json!({"provider": "deepseek", "modelId": "deepseek-v4-pro"}),
            ]
        );
    }

    #[test]
    fn unsolicited_model_changed_clears_stale_suppression_and_persists() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let mut scenario = base_scenario();
        scenario["setModel"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
            "set_model": [
                emit(json!({
                    "type": "model_changed",
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "low",
                })),
                emit(json!({
                    "type": "model_changed",
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                })),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());

        session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect("model change applies");
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "model_changed",
                "content": {
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "high",
                },
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "model_changed",
                "content": {
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "low",
                },
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "model_changed",
                "content": {"provider": "deepseek", "modelId": "deepseek-v4-pro"},
            }))
        );
        expect_no_event(&mut session);
        assert_eq!(
            transcript_model_changed(&session),
            vec![
                json!({
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "high",
                }),
                json!({
                    "provider": "deepseek",
                    "modelId": "deepseek-v4-pro",
                    "thinkingLevel": "low",
                }),
                json!({"provider": "deepseek", "modelId": "deepseek-v4-pro"}),
            ]
        );
    }

    #[test]
    fn post_crash_turn_missing_or_unavailable_key_surfaces_auth_missing_without_respawn() {
        fn missing(keychain: &FakeKeychain) {
            keychain.remove("deepseek");
        }
        fn unavailable(keychain: &FakeKeychain) {
            keychain.set_unavailable("deepseek", true);
        }
        for (label, configure) in [
            ("missing", missing as fn(&FakeKeychain)),
            ("unavailable", unavailable as fn(&FakeKeychain)),
        ] {
            let world = TestWorld::new();
            let mut session = world.open(true);
            let obs_path = observation_path(&session);
            let mut scenario = base_scenario();
            scenario["onCommand"] = json!({
                "prompt": [
                    emit(json!({"type": "turn_start"})),
                    {"op": "crash", "code": 7},
                ],
            });
            write_scenario(&session, &scenario);
            session.prompt("crash").expect("prompt accepted");
            assert_eq!(next_checked(&mut session), busy_event());
            assert_eq!(next_checked(&mut session), status_event("exited"));
            assert_eq!(
                next_checked(&mut session),
                expected(json!({
                    "type": "process_exited",
                    "content": {"exitCode": 7},
                }))
            );
            assert_eq!(
                session.next_event(EVENT_TIMEOUT),
                Err(SessionEventError::Rpc(RpcFailure::ProcessExited {
                    code: Some(7),
                }))
            );
            assert!(!session.is_spawned());
            let pid_before = read_observation(&obs_path)["pid"].clone();

            configure(&world.keychain);
            let error = session.prompt("next").expect_err("respawn must fail");
            assert_eq!(
                error,
                SessionCommandError::AuthMissing {
                    provider: Provider::Deepseek,
                },
                "{label}"
            );
            assert_eq!(session.model().provider, Provider::Deepseek, "{label}");
            assert_eq!(
                read_observation(&obs_path)["pid"],
                pid_before,
                "{label}: no child may spawn without the provider key"
            );
            assert!(!session.is_spawned(), "{label}");
        }
    }

    #[test]
    fn removed_key_never_touches_a_running_child_until_disposal() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("first turn").expect("first prompt accepted");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());

        // The spawned child received exactly the selected provider key.
        let observation = read_observation(&obs_path);
        let pid = observation_pid(&observation);
        assert!(pid_alive(pid));
        let env_keys = env_key_names(&observation);
        assert!(env_keys.contains(&"DEEPSEEK_API_KEY"), "{env_keys:?}");
        assert!(!env_keys.contains(&"ZAI_API_KEY"), "{env_keys:?}");
        assert_eq!(
            observation["envKeyHashes"],
            json!({"DEEPSEEK_API_KEY": SENTINEL_KEY_SHA256})
        );
        let initial_model = session.model().clone();

        // Removing the key from the keychain must not disturb the running
        // child: its injected environment is its custody until disposal.
        world.keychain.remove("deepseek");
        assert!(pid_alive(pid), "running child must survive key removal");
        assert!(session.is_spawned());
        assert_eq!(session.model(), &initial_model, "no silent provider switch");
        let after_removal = read_observation(&obs_path);
        assert_eq!(
            observation_pid(&after_removal),
            pid,
            "no respawn on removal"
        );
        assert_eq!(env_key_names(&after_removal), env_keys);
        assert_eq!(
            after_removal["envKeyHashes"],
            json!({"DEEPSEEK_API_KEY": SENTINEL_KEY_SHA256}),
            "injected environment is unchanged after removal"
        );
        expect_no_event(&mut session);

        // The live child keeps serving turns from its injected key.
        session
            .prompt("second turn")
            .expect("live child accepts prompts");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());
        expect_no_event(&mut session);
        let after_second_turn = read_observation(&obs_path);
        assert_eq!(
            observation_pid(&after_second_turn),
            pid,
            "the same child served both turns"
        );
        let prompts: Vec<&Value> = control_commands(&after_second_turn)
            .iter()
            .filter(|command| command["type"] == "prompt")
            .collect();
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0]["message"], "first turn");
        assert_eq!(prompts[1]["message"], "second turn");
        assert_eq!(
            after_second_turn["envKeyHashes"],
            json!({"DEEPSEEK_API_KEY": SENTINEL_KEY_SHA256})
        );
        session.dispose();
    }

    #[test]
    fn key_removed_after_use_blocks_respawn_as_auth_missing_and_restore_reinjects_fresh() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial_model = session.model().clone();
        let mut crash_scenario = base_scenario();
        crash_scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                {"op": "crash", "code": 7},
            ],
        });
        write_scenario(&session, &crash_scenario);
        session.prompt("start").expect("prompt accepted");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), status_event("exited"));
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "process_exited",
                "content": {"exitCode": 7},
            }))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Err(SessionEventError::Rpc(RpcFailure::ProcessExited {
                code: Some(7),
            }))
        );

        // The crashed child ran with the keychain key injected.
        let crashed = read_observation(&obs_path);
        let crashed_pid = observation_pid(&crashed);
        assert_eq!(
            crashed["envKeyHashes"],
            json!({"DEEPSEEK_API_KEY": SENTINEL_KEY_SHA256})
        );

        // Remove the key that was just used; a future spawn must observe it.
        world.keychain.remove("deepseek");
        let error = session
            .prompt("next")
            .expect_err("respawn must observe removal");
        assert_eq!(
            error,
            SessionCommandError::AuthMissing {
                provider: Provider::Deepseek,
            }
        );
        assert!(!error.to_string().contains(SENTINEL_KEY));
        assert!(!session.is_spawned());
        assert_eq!(session.model(), &initial_model, "no silent provider switch");
        assert_eq!(session.prepared().model(), &initial_model);
        assert_eq!(
            observation_pid(&read_observation(&obs_path)),
            crashed_pid,
            "no child may spawn without the provider key"
        );
        let overlay = session.prepared().overlay();
        assert!(
            overlay
                .model_roles
                .values()
                .all(|selector| selector == "deepseek/deepseek-v4-flash"),
            "role assignment must not change: {:?}",
            overlay.model_roles
        );

        // Restoring a different key value lets the next spawn inject afresh;
        // the removed key must never be reused.
        world.keychain.put("deepseek", Secret::new(RESTORED_KEY));
        let mut healthy = base_scenario();
        healthy["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &healthy);
        session
            .prompt("again")
            .expect("restored key allows respawn");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());
        let respowned = read_observation(&obs_path);
        let new_pid = observation_pid(&respowned);
        assert_ne!(new_pid, crashed_pid, "respawn produced a fresh child");
        let env_keys = env_key_names(&respowned);
        assert!(env_keys.contains(&"DEEPSEEK_API_KEY"), "{env_keys:?}");
        assert!(!env_keys.contains(&"ZAI_API_KEY"), "{env_keys:?}");
        assert_eq!(
            respowned["envKeyHashes"],
            json!({"DEEPSEEK_API_KEY": RESTORED_KEY_SHA256}),
            "the restored key value is injected, never the removed one"
        );
        let argv: Vec<&str> = respowned["argv"]
            .as_array()
            .expect("argv array")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for arg in &argv {
            assert!(!arg.contains(SENTINEL_KEY));
            assert!(!arg.contains(RESTORED_KEY));
        }
        assert_eq!(session.model(), &initial_model);
        expect_no_event(&mut session);
        session.dispose();
    }

    #[test]
    fn retry_after_key_removal_and_restoration_resends_once_without_duplicate_user_message() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let retained_text = "retry this turn after the key is saved again";
        let mut scenario = base_scenario();
        scenario["onCommandSequence"] = json!({"prompt": [
            [
                emit(json!({"type": "turn_start"})),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-retained-original",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": retained_text}],
                    },
                })),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-wire-failed",
                    "status": "error",
                    "error": {
                        "stopReason": "error",
                        "errorStatus": 401,
                        "errorMessage": "provider rejected the key",
                    },
                    "sessionSettled": true,
                })),
            ],
            [
                emit(json!({"type": "turn_start"})),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-wire-duplicate",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": retained_text}],
                    },
                })),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-assistant-recovered",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "Recovered."}],
                        "provider": "deepseek",
                        "model": "deepseek-v4-flash",
                        "stopReason": "stop",
                    },
                })),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-wire-retry",
                    "status": "success",
                    "sessionSettled": true,
                })),
            ],
        ]});
        write_scenario(&session, &scenario);
        session
            .prompt(retained_text)
            .expect("first prompt accepted");

        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "user_message",
                "content": {
                    "messageId": "msg-retained-original",
                    "text": retained_text,
                    "steering": false,
                },
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "turn_failed",
                "content": {
                    "messageId": "msg-retained-original",
                    "stopReason": "error",
                    "errorStatus": 401,
                    "errorMessage": "provider rejected the key",
                },
            }))
        );
        assert_eq!(next_checked(&mut session), idle_event());
        let pid = observation_pid(&read_observation(&obs_path));

        // The Citizen removes the rejected key and saves a fresh one before
        // retrying; the explicit retry must still resend exactly once.
        world.keychain.remove("deepseek");
        world.keychain.put("deepseek", Secret::new(RESTORED_KEY));

        session.retry_last_turn().expect("explicit retry accepted");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "assistant_message",
                "content": {
                    "messageId": "msg-assistant-recovered",
                    "blocks": [{"type": "text", "content": {"text": "Recovered."}}],
                    "stopReason": "stop",
                },
            }))
        );
        assert_eq!(next_checked(&mut session), idle_event());
        expect_no_event(&mut session);

        // A clean retry clears retention.
        assert_eq!(
            session.retry_last_turn(),
            Err(SessionCommandError::NoFailedTurnToRetry)
        );

        // The append-only transcript keeps the original user message once.
        let persisted = transcript_events(&session);
        assert_eq!(persisted.len(), 3);
        assert_eq!(persisted[0]["type"], "user_message");
        assert_eq!(
            persisted[0]["content"]["messageId"],
            "msg-retained-original"
        );
        assert_eq!(persisted[0]["content"]["text"], retained_text);
        assert_eq!(persisted[1]["type"], "turn_failed");
        assert_eq!(
            persisted[1]["content"]["messageId"],
            "msg-retained-original"
        );
        assert_eq!(persisted[1]["content"]["errorStatus"], 401);
        assert_eq!(persisted[2]["type"], "assistant_message");
        assert_eq!(
            persisted[2]["content"]["messageId"],
            "msg-assistant-recovered"
        );
        let user_count = persisted
            .iter()
            .filter(|event| event["type"] == "user_message")
            .count();
        assert_eq!(
            user_count, 1,
            "the retry must not duplicate the user message"
        );

        // The live child served the retry from its originally injected key.
        let observation = read_observation(&obs_path);
        assert_eq!(
            observation_pid(&observation),
            pid,
            "the live child served the retry without respawning"
        );
        assert_eq!(
            observation["envKeyHashes"],
            json!({"DEEPSEEK_API_KEY": SENTINEL_KEY_SHA256})
        );
        let prompts: Vec<&Value> = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "prompt")
            .collect();
        assert_eq!(prompts.len(), 2, "the retained text is resent exactly once");
        assert_eq!(prompts[0]["message"], retained_text);
        assert_eq!(prompts[1]["message"], retained_text);
        session.dispose();
    }

    #[test]
    fn provider_role_change_respawns_resumes_and_persists_model_changed() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());
        let old_observation = read_observation(&obs_path);
        let old_pid = observation_pid(&old_observation);
        assert!(pid_alive(old_pid));
        let native_file = single_native_file(&session);

        let desired = target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Medium);
        assert_eq!(
            session.apply_role_target(&desired),
            Ok(SessionTargetOutcome::Respawned)
        );
        let expected_model =
            SessionModel::new(Provider::Zai, "glm-5.3-flashx", "medium").expect("model");
        assert_eq!(session.model(), &expected_model);
        assert_eq!(session.prepared().model(), &expected_model);
        assert!(session.is_spawned());
        assert!(wait_for_dead(old_pid, Duration::from_secs(5)));

        let observation = read_observation(&obs_path);
        assert_ne!(observation_pid(&observation), old_pid);
        assert_eq!(
            observation["flags"]["model"].as_str(),
            Some("zai/glm-5.3-flashx")
        );
        assert_eq!(observation["flags"]["thinking"].as_str(), Some("medium"));
        assert_eq!(
            observation["flags"]["resume"].as_str(),
            Some(native_file.to_string_lossy().as_ref())
        );
        let env_keys = env_key_names(&observation);
        assert!(env_keys.contains(&"ZAI_API_KEY"));
        assert!(!env_keys.contains(&"DEEPSEEK_API_KEY"));

        let overlay = session.prepared().overlay();
        assert!(!overlay.retry_enabled);
        assert!(!overlay.retry_model_fallback);
        assert!(overlay.retry_fallback_chains.is_empty());
        assert!(!overlay.model_roles.is_empty());
        assert!(
            overlay
                .model_roles
                .values()
                .all(|selector| selector == "zai/glm-5.3-flashx"),
            "all helper roles must pin to the new model: {:?}",
            overlay.model_roles
        );
        assert!(overlay.compaction_enabled);
        assert_eq!(overlay.compaction_threshold_tokens, 250_000);
        let overlay_path = session.prepared().paths().overlay_path.clone();
        assert_eq!(
            fs::read_to_string(&overlay_path).expect("overlay readable"),
            session.prepared().overlay_yaml()
        );
        assert!(
            session
                .prepared()
                .overlay_yaml()
                .contains("zai/glm-5.3-flashx")
        );

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "model_changed",
                "content": {
                    "provider": "zai",
                    "modelId": "glm-5.3-flashx",
                    "thinkingLevel": "medium",
                },
            }))
        );
        expect_no_event(&mut session);
        assert_eq!(
            transcript_model_changed(&session),
            vec![json!({
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "medium",
            })]
        );
    }

    #[test]
    fn provider_role_change_resume_failure_renews_fresh_then_persists_model_changed() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial_session_id = session.session_id().to_string();
        let mut scenario = base_scenario();
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());
        let old_pid = observation_pid(&read_observation(&obs_path));
        assert!(pid_alive(old_pid));

        let mut failing = base_scenario();
        failing["failResume"] = json!(true);
        failing["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &failing);

        let desired = target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::High);
        assert_eq!(
            session.apply_role_target(&desired),
            Ok(SessionTargetOutcome::Respawned)
        );
        assert!(wait_for_dead(old_pid, Duration::from_secs(5)));
        assert_ne!(
            session.session_id(),
            initial_session_id,
            "failed resume must renew the Session row"
        );
        let observation = read_observation(&obs_path);
        assert!(
            observation["flags"]["resume"].is_null(),
            "renewed child must start a fresh native session"
        );
        assert_eq!(
            observation["flags"]["model"].as_str(),
            Some("zai/glm-5.3-flashx")
        );
        assert_eq!(observation["flags"]["thinking"].as_str(), Some("high"));
        let env_keys = env_key_names(&observation);
        assert!(env_keys.contains(&"ZAI_API_KEY"));
        assert!(!env_keys.contains(&"DEEPSEEK_API_KEY"));

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "model_changed",
                "content": {
                    "provider": "zai",
                    "modelId": "glm-5.3-flashx",
                    "thinkingLevel": "high",
                },
            }))
        );
        expect_no_event(&mut session);
        assert_eq!(
            transcript_model_changed(&session),
            vec![json!({
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "high",
            })]
        );
    }

    #[test]
    fn provider_role_change_missing_or_unavailable_key_leaves_session_child_and_events_untouched() {
        fn missing(keychain: &FakeKeychain) {
            keychain.remove("zai");
        }
        fn unavailable(keychain: &FakeKeychain) {
            keychain.set_unavailable("zai", true);
        }
        for (label, configure) in [
            ("missing", missing as fn(&FakeKeychain)),
            ("unavailable", unavailable as fn(&FakeKeychain)),
        ] {
            let world = TestWorld::new();
            let mut session = world.open(true);
            let obs_path = observation_path(&session);
            let mut scenario = base_scenario();
            scenario["onCommand"] = json!({
                "prompt": [
                    emit(json!({"type": "turn_start"})),
                    emit(json!({"type": "turn_end"})),
                ],
            });
            write_scenario(&session, &scenario);
            session.prompt("start").expect("started");
            assert_eq!(next_checked(&mut session), busy_event());
            assert_eq!(next_checked(&mut session), idle_event());
            let initial = session.model().clone();
            let observation_before = read_observation(&obs_path);
            let pid = observation_pid(&observation_before);
            assert!(pid_alive(pid));

            configure(&world.keychain);
            let desired = target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::High);
            let error = session
                .apply_role_target(&desired)
                .expect_err("new provider key is required before dispose");
            assert_eq!(
                error,
                SessionCommandError::AuthMissing {
                    provider: Provider::Zai,
                },
                "{label}"
            );
            assert_eq!(session.model(), &initial, "{label}");
            assert_eq!(session.prepared().model(), &initial, "{label}");
            assert!(session.is_spawned(), "{label}");
            assert!(pid_alive(pid), "{label}: old child must stay alive");
            assert_eq!(
                observation_pid(&read_observation(&obs_path)),
                pid,
                "{label}: no new child may spawn"
            );
            let observation = read_observation(&obs_path);
            let types = command_types(&observation);
            assert!(
                types.iter().all(|kind| kind != "set_model"
                    && kind != "set_thinking_level"
                    && kind != "abort"),
                "{label}: no RPC or abort allowed: {types:?}"
            );
            expect_no_event(&mut session);
            assert!(transcript_model_changed(&session).is_empty(), "{label}");
            session.dispose();
        }
    }

    #[test]
    fn provider_role_change_keychain_failure_stays_distinct_and_untouched() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());
        let initial = session.model().clone();
        let observation_before = read_observation(&obs_path);
        let pid = observation_pid(&observation_before);

        world.keychain.set_load_failure("zai", true);
        let desired = target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::High);
        let error = session
            .apply_role_target(&desired)
            .expect_err("keychain failure is not auth_missing");
        assert_eq!(
            error,
            SessionCommandError::Launch(LaunchError::KeychainFailure {
                provider: Provider::Zai,
                error: KeychainError::Load,
            })
        );
        assert_eq!(session.model(), &initial);
        assert_eq!(session.prepared().model(), &initial);
        assert!(session.is_spawned());
        assert!(pid_alive(pid));
        assert_eq!(observation_pid(&read_observation(&obs_path)), pid);
        expect_no_event(&mut session);
        assert!(transcript_model_changed(&session).is_empty());
        session.dispose();
    }

    #[test]
    fn new_sessions_resolve_role_defaults_and_overrides_into_explicit_spawn_models_and_keys() {
        let world = TestWorld::new();
        let worktree = world.dir.path().join("role-worktree");
        fs::create_dir_all(&worktree).expect("role worktree");
        let defaults = ModelRoleOverrides::default();
        spawn_resolved_role_session(
            &world,
            "role-default-mind",
            ModelRole::Mind,
            SessionProfile::mind(),
            None,
            &defaults,
            &target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::High),
        );
        spawn_resolved_role_session(
            &world,
            "role-default-drone",
            ModelRole::Drone,
            SessionProfile::drone(),
            Some(&worktree),
            &defaults,
            &target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::High),
        );
        spawn_resolved_role_session(
            &world,
            "role-default-special",
            ModelRole::SpecialCircumstances,
            SessionProfile::drone(),
            Some(&worktree),
            &defaults,
            &target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::High),
        );

        let overrides = ModelRoleOverrides {
            mind: Some(RoleAssignment {
                provider: Provider::Zai,
                model_id: "glm-5.3-flashx".to_string(),
                thinking_level: Some(ThinkingLevel::Low),
            }),
            drone: Some(RoleAssignment {
                provider: Provider::Deepseek,
                model_id: "deepseek-v4-pro".to_string(),
                thinking_level: Some(ThinkingLevel::Medium),
            }),
            special_circumstances: Some(RoleAssignment {
                provider: Provider::Zai,
                model_id: "glm-5.3-flashx".to_string(),
                thinking_level: Some(ThinkingLevel::Xhigh),
            }),
        };
        spawn_resolved_role_session(
            &world,
            "role-override-mind",
            ModelRole::Mind,
            SessionProfile::mind(),
            None,
            &overrides,
            &target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Low),
        );
        spawn_resolved_role_session(
            &world,
            "role-override-drone",
            ModelRole::Drone,
            SessionProfile::drone(),
            Some(&worktree),
            &overrides,
            &target(Provider::Deepseek, "deepseek-v4-pro", ThinkingLevel::Medium),
        );
        spawn_resolved_role_session(
            &world,
            "role-override-special",
            ModelRole::SpecialCircumstances,
            SessionProfile::drone(),
            Some(&worktree),
            &overrides,
            &target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Xhigh),
        );
    }

    #[test]
    fn live_thinking_level_accepts_closed_set_and_rejects_unknown_levels() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["setThinkingLevel"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());

        let levels = [
            ThinkingLevel::Off,
            ThinkingLevel::Minimal,
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::Xhigh,
            ThinkingLevel::Max,
            ThinkingLevel::Auto,
        ];
        for level in levels {
            session
                .set_thinking_level(level.as_str())
                .expect("closed thinking level applies");
            assert_eq!(session.model().thinking_level, level);
        }

        let model_before_invalid = session.model().clone();
        for level in [
            "",
            " ",
            "\t",
            "high level",
            "high\n",
            "high\0",
            "turbo",
            "HIGH",
            "auto ",
        ] {
            assert_eq!(
                session.set_thinking_level(level),
                Err(SessionCommandError::InvalidThinkingLevel)
            );
        }
        assert_eq!(session.model(), &model_before_invalid);

        let observation = read_observation(&obs_path);
        let thinking: Vec<&Value> = control_commands(&observation)
            .iter()
            .filter(|command| command["type"] == "set_thinking_level")
            .collect();
        let expected: Vec<&str> = levels.iter().map(|level| level.as_str()).collect();
        assert_eq!(thinking.len(), expected.len());
        for (command, level) in thinking.iter().zip(expected) {
            assert_eq!(command["level"], level);
        }

        session.dispose();
    }

    #[test]
    fn unstarted_model_and_thinking_changes_update_prepared_without_spawning_or_wire_commands() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);

        session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect("pre-start model update applies");
        session
            .set_thinking_level("low")
            .expect("pre-start thinking update applies");

        assert!(!session.is_spawned());
        assert_eq!(session.state(), SessionState::Prepared);
        assert!(!obs_path.exists());
        let expected =
            SessionModel::new(Provider::Deepseek, "deepseek-v4-pro", "low").expect("updated model");
        assert_eq!(session.model(), &expected);
        assert_eq!(session.prepared().model(), &expected);
        let overlay_path = session.prepared().paths().overlay_path.clone();
        let overlay_on_disk = fs::read_to_string(&overlay_path).expect("overlay readable");
        assert_eq!(overlay_on_disk, session.prepared().overlay_yaml());
        assert!(overlay_on_disk.contains("deepseek/deepseek-v4-pro"));

        let mut scenario = base_scenario();
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);

        session
            .prompt("launch with updated model")
            .expect("prompt accepted");
        assert!(session.is_spawned());
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());
        assert_eq!(session.model(), session.prepared().model());

        let observation = read_observation(&obs_path);
        assert_eq!(
            observation["flags"]["model"].as_str(),
            Some("deepseek/deepseek-v4-pro")
        );
        assert_eq!(observation["flags"]["thinking"].as_str(), Some("low"));
        let argv: Vec<&str> = observation["argv"]
            .as_array()
            .expect("argv array")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let model_index = argv
            .iter()
            .position(|arg| *arg == "--model")
            .expect("--model in argv");
        assert_eq!(argv[model_index + 1], "deepseek/deepseek-v4-pro");
        let thinking_index = argv
            .iter()
            .position(|arg| *arg == "--thinking")
            .expect("--thinking in argv");
        assert_eq!(argv[thinking_index + 1], "low");

        let types = command_types(&observation);
        assert!(
            types
                .iter()
                .all(|kind| kind != "set_model" && kind != "set_thinking_level"),
            "pre-start changes must not send model or thinking control commands"
        );
        assert_eq!(
            types
                .iter()
                .filter(|kind| kind.as_str() == "prompt")
                .count(),
            1
        );

        session.dispose();
    }

    #[test]
    fn busy_session_rejects_model_and_thinking_changes_without_wire_commands() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial = session.model().clone();
        let mut scenario = base_scenario();
        scenario["onCommand"] = json!({
            "prompt": [emit(json!({"type": "turn_start"}))],
        });
        write_scenario(&session, &scenario);

        session
            .prompt("hold the turn open")
            .expect("prompt accepted");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(session.status(), SessionStatusState::Busy);

        let error = session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect_err("model change is refused while busy");
        assert_eq!(
            error,
            SessionCommandError::NotIdle {
                status: SessionStatusState::Busy
            }
        );
        assert_eq!(session.model(), &initial);

        let error = session
            .set_thinking_level("low")
            .expect_err("thinking change is refused while busy");
        assert_eq!(
            error,
            SessionCommandError::NotIdle {
                status: SessionStatusState::Busy
            }
        );
        assert_eq!(session.model(), &initial);

        let observation = read_observation(&obs_path);
        let types = command_types(&observation);
        assert!(
            types.iter().all(|kind| kind != "set_model"),
            "busy refusal must not send set_model"
        );
        assert!(
            types.iter().all(|kind| kind != "set_thinking_level"),
            "busy refusal must not send set_thinking_level"
        );

        session.dispose();
    }

    #[test]
    fn prompt_in_flight_blocks_idle_commands_before_turn_events_are_drained() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial = session.model().clone();
        let mut scenario = base_scenario();
        scenario["setModel"] = json!({"reply": "success"});
        scenario["setThinkingLevel"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);

        session
            .prompt("hold the turn open")
            .expect("prompt accepted");
        assert_eq!(session.status(), SessionStatusState::Idle);

        let error = session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect_err("model change is refused while a prompt is in flight");
        assert_eq!(error, SessionCommandError::PromptInFlight);
        let error = session
            .set_thinking_level("low")
            .expect_err("thinking change is refused while a prompt is in flight");
        assert_eq!(error, SessionCommandError::PromptInFlight);
        assert_eq!(session.model(), &initial);

        assert_eq!(next_checked(&mut session), busy_event());
        let error = session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect_err("model change is still refused after turn_start");
        assert_eq!(
            error,
            SessionCommandError::NotIdle {
                status: SessionStatusState::Busy
            }
        );

        assert_eq!(next_checked(&mut session), idle_event());
        session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect("model change applies after turn_end/idle is drained");
        session
            .set_thinking_level("low")
            .expect("thinking change applies after turn_end/idle is drained");
        assert_eq!(
            session.model(),
            &SessionModel::new(Provider::Deepseek, "deepseek-v4-pro", "low")
                .expect("updated model")
        );

        let observation = read_observation(&obs_path);
        let types = command_types(&observation);
        assert_eq!(
            types
                .iter()
                .filter(|kind| kind.as_str() == "set_model")
                .count(),
            1,
            "refused idle commands must not send set_model"
        );
        assert_eq!(
            types
                .iter()
                .filter(|kind| kind.as_str() == "set_thinking_level")
                .count(),
            1,
            "refused idle commands must not send set_thinking_level"
        );
        let prompt_index = types
            .iter()
            .position(|kind| kind == "prompt")
            .expect("prompt command recorded");
        let set_model_index = types
            .iter()
            .position(|kind| kind == "set_model")
            .expect("set_model command recorded");
        assert!(prompt_index < set_model_index);

        session.dispose();
    }

    #[test]
    fn prompt_result_error_clears_prompt_in_flight_guard() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let mut scenario = base_scenario();
        scenario["setModel"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({
                    "type": "prompt_result",
                    "status": "error",
                    "error": {"stopReason": "error", "errorMessage": "prompt failed"},
                })),
            ],
        });
        write_scenario(&session, &scenario);

        session.prompt("fails").expect("prompt accepted");
        assert_eq!(
            session.set_model(Provider::Deepseek, "deepseek-v4-pro"),
            Err(SessionCommandError::PromptInFlight)
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "turn_failed",
                "content": {
                    "stopReason": "error",
                    "errorMessage": "prompt failed",
                },
            }))
        );
        session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect("prompt_result error clears the in-flight prompt");

        session.dispose();
    }

    #[test]
    fn terminal_lifecycle_frame_clears_prompt_in_flight_even_without_status_change() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let mut scenario = base_scenario();
        scenario["setModel"] = json!({"reply": "success"});
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_end"})),
                emit(json!({"type": "notice", "level": "info", "message": "settled"})),
            ],
        });
        write_scenario(&session, &scenario);

        session.prompt("settled").expect("prompt accepted");
        assert_eq!(
            session.set_model(Provider::Deepseek, "deepseek-v4-pro"),
            Err(SessionCommandError::PromptInFlight)
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "notice",
                "content": {"level": "info", "message": "settled"},
            }))
        );
        session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect("terminal lifecycle frame clears the in-flight prompt");

        session.dispose();
    }

    #[test]
    fn provider_change_requires_respawn_without_spawn_command_or_state_mutation() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial = session.model().clone();

        let error = session
            .set_model(Provider::Zai, "glm-5.3-flashx")
            .expect_err("provider change is refused");
        assert_eq!(
            error,
            SessionCommandError::ProviderChangeRequiresRespawn {
                current: Provider::Deepseek,
                requested: Provider::Zai,
            }
        );
        assert!(!session.is_spawned());
        assert_eq!(session.model(), &initial);
        assert!(!obs_path.exists());

        write_scenario(&session, &base_scenario());
        session.prompt("start").expect("started");
        let error = session
            .set_model(Provider::Zai, "glm-5.3-flashx")
            .expect_err("provider change is refused after start");
        assert_eq!(
            error,
            SessionCommandError::ProviderChangeRequiresRespawn {
                current: Provider::Deepseek,
                requested: Provider::Zai,
            }
        );
        assert_eq!(session.model(), &initial);

        let observation = read_observation(&obs_path);
        assert!(
            command_types(&observation)
                .iter()
                .all(|kind| kind != "set_model"),
            "provider change must not send set_model"
        );

        session.dispose();
    }

    #[test]
    fn invalid_model_and_thinking_targets_are_rejected_before_spawn() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial = session.model().clone();

        for model_id in ["", " ", "deepseek v4", "deepseek\nv4"] {
            assert_eq!(
                session.set_model(Provider::Deepseek, model_id),
                Err(SessionCommandError::InvalidModel)
            );
        }
        for level in [
            "",
            " ",
            "\t",
            "high level",
            "high\n",
            "high\0",
            "turbo",
            "HIGH",
            "auto ",
        ] {
            assert_eq!(
                session.set_thinking_level(level),
                Err(SessionCommandError::InvalidThinkingLevel)
            );
        }
        assert_eq!(
            session.set_model(Provider::LocalJev, "jev-1.14"),
            Err(SessionCommandError::Launch(
                LaunchError::UnsupportedProvider(Provider::LocalJev)
            ))
        );

        assert!(!session.is_spawned());
        assert_eq!(session.state(), SessionState::Prepared);
        assert_eq!(session.model(), &initial);
        assert!(!obs_path.exists());
    }

    #[test]
    fn refused_model_and_thinking_commands_are_typed_and_leave_state_unchanged() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let initial = session.model().clone();
        let mut scenario = base_scenario();
        scenario["setModel"] = json!({"reply": "refuse"});
        scenario["setThinkingLevel"] = json!({"reply": "refuse"});
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());

        let error = session
            .set_model(Provider::Deepseek, "deepseek-v4-pro")
            .expect_err("model refusal is typed");
        assert_eq!(
            error,
            SessionCommandError::CommandRefused {
                command: CommandKind::SetModel
            }
        );
        assert_eq!(session.model(), &initial);

        let error = session
            .set_thinking_level("low")
            .expect_err("thinking refusal is typed");
        assert_eq!(
            error,
            SessionCommandError::CommandRefused {
                command: CommandKind::SetThinkingLevel
            }
        );
        assert_eq!(session.model(), &initial);

        let observation = read_observation(&obs_path);
        let types = command_types(&observation);
        assert_eq!(
            types
                .iter()
                .filter(|kind| kind.as_str() == "set_model")
                .count(),
            1
        );
        assert_eq!(
            types
                .iter()
                .filter(|kind| kind.as_str() == "set_thinking_level")
                .count(),
            1
        );

        session.dispose();
    }

    #[test]
    fn prepared_session_operations_never_spawn_before_prompt() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario();
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);

        assert_eq!(session.state(), SessionState::Prepared);
        assert!(!session.is_spawned());
        assert_eq!(session.status(), SessionStatusState::Idle);
        assert_eq!(
            session.snapshot_event(),
            expected(json!({
                "type": "session_snapshot",
                "content": {"state": "idle", "pendingTools": []},
            }))
        );
        {
            let mut subscription = session.subscribe();
            assert_eq!(
                subscription
                    .next_event(EVENT_TIMEOUT)
                    .expect("subscription snapshot"),
                expected(json!({
                    "type": "session_snapshot",
                    "content": {"state": "idle", "pendingTools": []},
                }))
            );
        }
        session
            .set_host_tools(vec![json!({
                "name": "read_guidance",
                "description": "Read guidance",
                "parameters": {"type": "object"},
            })])
            .expect("prestart host tools");
        session.abort().expect("abort before start is a no-op");
        assert_eq!(
            session.steer("steer before prompt"),
            Err(SessionCommandError::NotStarted)
        );
        assert_eq!(
            session.follow_up("follow up before prompt"),
            Err(SessionCommandError::NotStarted)
        );
        assert_eq!(session.compact(None), Err(SessionCommandError::NotStarted));
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Err(SessionEventError::NotStarted)
        );
        assert!(!session.is_spawned());
        assert_eq!(session.state(), SessionState::Prepared);
        assert!(!obs_path.exists(), "pre-prompt operations must not spawn");

        session
            .prompt("first prompt")
            .expect("prompt starts lazily");
        assert!(session.is_spawned());
        assert_eq!(session.state(), SessionState::Started);
        assert!(obs_path.exists(), "first prompt must spawn the child");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(next_checked(&mut session), idle_event());
        session.dispose();
    }

    #[test]
    fn subscribe_emits_snapshot_first_then_live_typed_deltas_and_status() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let mut scenario = base_scenario();
        scenario["steps"] = json!([
            emit(json!({"type": "turn_start"})),
            emit(json!({
                "type": "message_start",
                "messageId": "msg-sub",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "He"}],
                },
            })),
            emit(json!({
                "type": "message_update",
                "messageId": "msg-sub",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "Hello"}],
                },
                "assistantMessageEvent": {
                    "type": "text_delta",
                    "contentIndex": 0,
                    "delta": "llo",
                },
            })),
            emit(json!({"type": "turn_end"})),
        ]);
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(session.status(), SessionStatusState::Busy);

        let delivered: Vec<SessionEvent> = {
            let mut subscription = session.subscribe();
            let mut delivered = Vec::new();
            for _ in 0..3 {
                let event = subscription
                    .next_event(EVENT_TIMEOUT)
                    .expect("subscription event");
                assert_clean_event(&event);
                delivered.push(event);
            }
            delivered
        };

        assert_eq!(
            delivered[0],
            expected(json!({
                "type": "session_snapshot",
                "content": {"state": "busy", "pendingTools": []},
            }))
        );
        assert_eq!(
            delivered[1],
            expected(json!({
                "type": "assistant_delta",
                "content": {"messageId": "msg-sub", "delta": "llo"},
            }))
        );
        assert_eq!(delivered[2], idle_event());
        assert_eq!(session.status(), SessionStatusState::Idle);

        session.dispose();
    }

    #[test]
    fn dispose_gracefully_returns_outcome_and_exits_with_status_events() {
        let world = TestWorld::new();
        let mut session = world.open(true);
        let mut scenario = base_scenario();
        scenario["onCommand"] = json!({
            "prompt": [
                emit(json!({"type": "turn_start"})),
                emit(json!({"type": "turn_end"})),
            ],
        });
        write_scenario(&session, &scenario);

        assert_eq!(session.status(), SessionStatusState::Idle);
        session.prompt("finish quickly").expect("prompt accepted");
        assert_eq!(next_checked(&mut session), busy_event());
        assert_eq!(session.status(), SessionStatusState::Busy);
        assert_eq!(next_checked(&mut session), idle_event());
        assert_eq!(session.status(), SessionStatusState::Idle);

        let outcome = session.dispose_gracefully(DisposeOptions {
            send_abort: false,
            timing: DisposeTiming::default(),
        });
        assert!(outcome.exited, "stand-in must exit on stdin close");
        assert!(!session.is_spawned());
        assert_eq!(session.state(), SessionState::Prepared);
        assert_eq!(session.status(), SessionStatusState::Exited);

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "exited"},
            }))
        );
        let error = session
            .next_event(EVENT_TIMEOUT)
            .expect_err("disposed terminal error follows exited status");
        assert!(matches!(
            error,
            tessik_agent::SessionEventError::Rpc(tessik_agent::rpc::error::RpcFailure::Disposed)
        ));
    }
}
