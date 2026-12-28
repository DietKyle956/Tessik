//! Real-spawn acceptance tests for TES-83 fresh-session preparation and
//! activation for the `start_new_session` Card effect against the scripted
//! `tessik-omp-standin` child and a real `Store` ledger.

mod common;

#[cfg(unix)]
mod unix {
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use crate::common::NoopHandler;
    use serde_json::{Value, json};
    use tessik_agent::launch::{
        HostEnvironment, SessionModel, SessionProfile, SessionRequest, compute_resume_stamp,
    };
    use tessik_agent::omp::{OmpCapabilities, VerifiedOmpBinary};
    use tessik_agent::rpc::limits::RpcLimits;
    use tessik_agent::session::{Session, SessionClock, SessionClockError, SessionEventError};
    use tessik_contract::{Provider, SessionEvent, SessionKind};
    use tessik_core::keychain::{Keychain, KeychainError};
    use tessik_core::secret::Secret;
    use tessik_core::{HostToolHandler, HostToolScope, SessionRowStatus};
    use tessik_store::{EventsQuery, Store};

    const STANDIN_PATH: &str = env!("CARGO_BIN_EXE_tessik-omp-standin");
    const OMP_VERSION: &str = "18.12.6";
    const PROMPT: &str = "new session system prompt";
    const EVENT_TIMEOUT: Duration = Duration::from_secs(5);
    const QUIET_TIMEOUT: Duration = Duration::from_millis(100);

    struct FakeKeychain {
        entries: BTreeMap<String, Secret>,
    }

    impl FakeKeychain {
        fn new() -> Self {
            let mut entries = BTreeMap::new();
            entries.insert(
                "deepseek".to_string(),
                Secret::new("sk-new-session-sentinel-7a3f9c2e1b"),
            );
            entries.insert(
                "zai".to_string(),
                Secret::new("sk-zai-new-session-sentinel-4d2a"),
            );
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

    struct FixedClock {
        now_ms: i64,
    }

    impl FixedClock {
        fn new(now_ms: i64) -> Self {
            Self { now_ms }
        }
    }

    impl SessionClock for FixedClock {
        fn now_unix_ms(&self) -> Result<i64, SessionClockError> {
            Ok(self.now_ms)
        }
    }

    struct FailingClock(SessionClockError);

    impl SessionClock for FailingClock {
        fn now_unix_ms(&self) -> Result<i64, SessionClockError> {
            Err(self.0)
        }
    }

    struct TestWorld {
        dir: tempfile::TempDir,
        keychain: FakeKeychain,
        store: Arc<Store>,
        history: PathBuf,
    }

    impl TestWorld {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = Arc::new(Store::open(&dir.path().join("hub.db")).expect("open store"));
            let history = dir.path().join("observation-history.jsonl");
            Self {
                dir,
                keychain: FakeKeychain::new(),
                store,
                history,
            }
        }

        fn tessik_home(&self) -> PathBuf {
            self.dir.path().join("tessik-state")
        }

        #[allow(clippy::too_many_arguments)]
        fn open(
            &self,
            session_id: &str,
            profile: SessionProfile,
            host_tools: Vec<Value>,
            system_prompt: &str,
            drone_cwd: Option<&Path>,
            drone_id: Option<&str>,
        ) -> Session<'_> {
            let tessik_home = self.tessik_home();
            let request = SessionRequest::new(
                &tessik_home,
                session_id,
                profile,
                test_model(),
                system_prompt,
                drone_cwd,
            )
            .with_drone_id(drone_id);
            let scope = if profile.is_mind() {
                HostToolScope::Mind
            } else {
                HostToolScope::Drone {
                    task_id: "task-new-session".to_string(),
                    drone_id: drone_id.unwrap_or("drone-new-session").to_string(),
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
                RpcLimits::default(),
            )
            .expect("open session")
        }

        fn write_scenario(&self, session: &Session<'_>, overrides: &Value) {
            let profile = *session.prepared().profile();
            let builtins = if profile.is_mind() {
                json!([])
            } else {
                json!([
                    {"name": "read"},
                    {"name": "bash"},
                    {"name": "edit"},
                    {"name": "write"},
                ])
            };
            let mut scenario = json!({
                "observationHistoryPath": self.history.to_string_lossy(),
                "getState": {
                    "statefulTools": true,
                    "builtinTools": builtins,
                },
            });
            if let Value::Object(extra) = overrides {
                let target = scenario.as_object_mut().expect("scenario object");
                for (key, value) in extra {
                    target.insert(key.clone(), value.clone());
                }
            }
            let path = session
                .prepared()
                .paths()
                .home
                .join("standin-scenario.json");
            fs::write(
                &path,
                serde_json::to_vec(&scenario).expect("serialize scenario"),
            )
            .expect("write scenario");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("scenario mode");
        }

        fn read_history(&self) -> Vec<Value> {
            match fs::read_to_string(&self.history) {
                Ok(text) => text
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .map(|line| serde_json::from_str(line).expect("history line JSON"))
                    .collect(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(error) => panic!("failed to read observation history: {error}"),
            }
        }

        fn session_count(&self) -> usize {
            self.store.snapshot().expect("snapshot").sessions.len()
        }

        fn event_count(&self) -> usize {
            self.store
                .events(&EventsQuery {
                    limit: 100,
                    ..EventsQuery::default()
                })
                .expect("events")
                .len()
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
            "New Session Author",
            "new-session@example.test",
            "New Session Committer",
        )
    }

    fn test_model() -> SessionModel {
        SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").expect("model")
    }

    fn host_tools() -> Vec<Value> {
        vec![json!({
            "name": "read_guidance",
            "description": "Read standing guidance",
            "parameters": {
                "type": "object",
                "properties": {"section": {"type": "string"}},
                "required": ["section"],
            },
        })]
    }

    fn emit(frame: Value) -> Value {
        json!({"op": "emit", "frame": frame})
    }

    fn expected(value: Value) -> SessionEvent {
        serde_json::from_value(value).expect("event literal")
    }

    fn next_checked(session: &mut Session<'_>) -> SessionEvent {
        session.next_event(EVENT_TIMEOUT).expect("next event")
    }

    fn transcript_events(path: &Path) -> Vec<SessionEvent> {
        let contents = fs::read_to_string(path).expect("read transcript");
        contents
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str::<SessionEvent>(line).expect("transcript line"))
            .collect()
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
                "observation was not written: {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn observation_pid(observation: &Value) -> u32 {
        u32::try_from(observation["pid"].as_u64().expect("pid")).expect("pid u32")
    }

    fn native_dir_entries(session: &Session<'_>) -> Vec<String> {
        let dir = session.prepared().paths().native_session_dir.clone();
        let mut entries: Vec<String> = fs::read_dir(dir)
            .expect("native session dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        entries.sort();
        entries
    }

    fn stop_session(session: &mut Session<'_>) {
        session.dispose();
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
        let deadline = Instant::now() + timeout;
        loop {
            if !pid_alive(pid) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn failing_turn_scenario(retained_text: &str) -> Value {
        json!({
            "onCommandSequence": {
                "prompt": [[
                    emit(json!({"type": "turn_start"})),
                    emit(json!({
                        "type": "message_end",
                        "messageId": "msg-original",
                        "message": {
                            "role": "user",
                            "content": [{"type": "text", "text": retained_text}],
                        },
                    })),
                    emit(json!({
                        "type": "prompt_result",
                        "messageId": "msg-wire-original",
                        "status": "error",
                        "error": {
                            "stopReason": "error",
                            "errorStatus": 400,
                            "errorId": 8388608,
                            "retryable": false,
                            "errorMessage": "context overflow",
                        },
                        "sessionSettled": true,
                    })),
                ]],
            },
        })
    }

    fn recovery_scenario(retained_text: &str) -> Value {
        json!({
            "onCommandSequence": {
                "prompt": [[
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
                        "messageId": "msg-wire-recovery",
                        "status": "success",
                        "sessionSettled": true,
                    })),
                ]],
            },
        })
    }

    fn finish_failed_turn(session: &mut Session<'_>, transcript: &Path, retained_text: &str) {
        let busy = expected(json!({"type": "session_status", "content": {"state": "busy"}}));
        let user = expected(json!({
            "type": "user_message",
            "content": {"messageId": "msg-original", "text": retained_text, "steering": false},
        }));
        let failed = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-original",
                "stopReason": "error",
                "errorStatus": 400,
                "errorId": 8388608,
                "retryable": false,
                "errorMessage": "context overflow",
            },
        }));
        let idle = expected(json!({"type": "session_status", "content": {"state": "idle"}}));
        assert_eq!(next_checked(session), busy);
        assert_eq!(next_checked(session), user.clone());
        assert_eq!(next_checked(session), failed.clone());
        assert_eq!(next_checked(session), idle);
        assert_eq!(transcript_events(transcript), vec![user, failed]);
    }

    #[test]
    fn preparing_new_session_spawns_fresh_child_without_store_mutation_and_discard_cleans_up() {
        let world = TestWorld::new();
        let tools = host_tools();
        let retained_text = "retry after context overflow";
        let initial_ms = 1_700_000_000_000;
        let prepared_ms = 1_700_000_050_000;
        let mut session = world.open(
            "sess-fresh-prepare",
            SessionProfile::mind(),
            tools.clone(),
            PROMPT,
            None,
            None,
        );
        let transcript = session.prepared().paths().transcript_path.clone();
        world.write_scenario(&session, &failing_turn_scenario(retained_text));
        session.set_clock(Arc::new(FixedClock::new(initial_ms)));
        session.prompt(retained_text).expect("initial prompt");
        let old_pid = observation_pid(&read_observation(&observation_path(&session)));
        finish_failed_turn(&mut session, &transcript, retained_text);
        let old_row = world
            .store
            .get_session("sess-fresh-prepare")
            .expect("read row")
            .expect("old row");
        assert_eq!(
            old_row.native_session_file,
            "sessions/sess-fresh-prepare/omp/native-1.jsonl"
        );
        let old_native = world.tessik_home().join(&old_row.native_session_file);
        let events_before = world.event_count();
        let seq_before = world.store.snapshot().expect("snapshot").seq;

        world.write_scenario(&session, &json!({}));
        session.set_clock(Arc::new(FixedClock::new(prepared_ms)));
        let prepared = session
            .prepare_new_session()
            .expect("prepare fresh session");
        let facts = prepared.facts().clone();

        assert_eq!(facts.previous_session_id, "sess-fresh-prepare");
        assert_ne!(facts.id, facts.previous_session_id);
        assert_eq!(facts.kind, SessionKind::Mind);
        assert_eq!(facts.session_dir, "sess-fresh-prepare");
        assert_eq!(
            facts.native_session_file,
            "sessions/sess-fresh-prepare/omp/native-2.jsonl"
        );
        let stamp =
            compute_resume_stamp(PROMPT, &SessionProfile::mind(), &tools).expect("resume stamp");
        assert_eq!(facts.stamp, stamp.stamp);
        assert_eq!(facts.prompt_hash, stamp.prompt_hash);
        assert_eq!(facts.tools_hash, stamp.tools_hash);
        assert_eq!(
            facts.cwd,
            session.prepared().cwd().to_string_lossy().into_owned()
        );
        assert_eq!(facts.created_at_ms, prepared_ms);

        assert_eq!(world.event_count(), events_before);
        assert_eq!(world.store.snapshot().expect("snapshot").seq, seq_before);
        assert_eq!(world.session_count(), 1);
        assert_eq!(
            world
                .store
                .get_session("sess-fresh-prepare")
                .expect("read row")
                .expect("old row"),
            old_row,
            "preparation must not mutate the previous Session row"
        );
        assert!(
            world
                .store
                .get_session(&facts.id)
                .expect("read new row")
                .is_none(),
            "preparation must not insert the new Session row"
        );

        let new_native = world.tessik_home().join(&facts.native_session_file);
        assert!(
            new_native.is_file(),
            "fresh child materializes a new native file"
        );
        assert!(old_native.is_file());
        assert_eq!(
            native_dir_entries(&session),
            vec!["native-1.jsonl".to_string(), "native-2.jsonl".to_string()]
        );
        let new_observation = read_observation(&observation_path(&session));
        let new_pid = observation_pid(&new_observation);
        assert_ne!(
            new_pid, old_pid,
            "preparation spawns a distinct fresh child"
        );
        assert!(pid_alive(new_pid));
        assert!(
            pid_alive(old_pid),
            "the old child stays live until activation or discard"
        );
        assert!(new_observation["flags"]["resume"].is_null());
        assert_eq!(
            new_observation["flags"]["sessionDir"].as_str(),
            Some(
                session
                    .prepared()
                    .paths()
                    .native_session_dir
                    .to_string_lossy()
                    .as_ref()
            )
        );
        let prompts = new_observation["lifecycle"]["controlCommands"]
            .as_array()
            .expect("controlCommands array")
            .iter()
            .filter(|command| command["type"] == "prompt")
            .count();
        assert_eq!(prompts, 0, "preparation must not prompt the new child");
        assert_eq!(session.session_id(), "sess-fresh-prepare");

        prepared.discard().expect("discard prepared session");

        assert!(wait_for_dead(new_pid, Duration::from_secs(5)));
        assert!(
            !new_native.exists(),
            "discarding must remove the uncommitted native session file"
        );
        assert!(old_native.is_file());
        assert_eq!(
            native_dir_entries(&session),
            vec!["native-1.jsonl".to_string()],
            "discard must leave no orphan native files"
        );
        assert_eq!(world.session_count(), 1);
        assert_eq!(world.event_count(), events_before);
        assert_eq!(
            world
                .store
                .get_session("sess-fresh-prepare")
                .expect("read row")
                .expect("old row"),
            old_row
        );
        assert_eq!(session.session_id(), "sess-fresh-prepare");
        assert!(session.is_spawned());
        assert!(
            pid_alive(old_pid),
            "discarding must leave the old child untouched"
        );

        stop_session(&mut session);
    }

    #[test]
    fn preparing_new_session_refuses_without_an_open_previous_row_or_clock() {
        let world = TestWorld::new();
        let mut session = world.open(
            "sess-fresh-refuse",
            SessionProfile::mind(),
            host_tools(),
            PROMPT,
            None,
            None,
        );
        world.write_scenario(&session, &json!({}));
        let error = session
            .prepare_new_session()
            .err()
            .expect("unstarted session has no previous row");
        assert!(matches!(
            error,
            tessik_agent::launch::LaunchError::SessionLedger(_)
        ));
        assert!(!session.is_spawned());
        assert!(world.read_history().is_empty());
        assert_eq!(world.event_count(), 0);

        session.prompt("start").expect("initial prompt");
        session.set_clock(Arc::new(FailingClock(SessionClockError::Unavailable)));
        let history_before = world.read_history().len();
        let error = session
            .prepare_new_session()
            .err()
            .expect("failing clock refuses preparation");
        assert_eq!(
            error,
            tessik_agent::launch::LaunchError::Clock(SessionClockError::Unavailable)
        );
        assert_eq!(world.read_history().len(), history_before);
        assert_eq!(
            native_dir_entries(&session),
            vec!["native-1.jsonl".to_string()]
        );
        assert_eq!(world.session_count(), 1);
        stop_session(&mut session);
    }

    #[test]
    fn activating_prepared_session_swaps_generation_and_retries_retained_turn_once() {
        let world = TestWorld::new();
        let tools = host_tools();
        let retained_text = "retry after context overflow";
        let initial_ms = 1_700_000_000_000;
        let prepared_ms = 1_700_000_050_000;
        let mut session = world.open(
            "sess-fresh-activate",
            SessionProfile::mind(),
            tools.clone(),
            PROMPT,
            None,
            None,
        );
        let transcript = session.prepared().paths().transcript_path.clone();
        world.write_scenario(&session, &failing_turn_scenario(retained_text));
        session.set_clock(Arc::new(FixedClock::new(initial_ms)));
        session.prompt(retained_text).expect("initial prompt");
        let old_pid = observation_pid(&read_observation(&observation_path(&session)));
        finish_failed_turn(&mut session, &transcript, retained_text);

        world.write_scenario(&session, &recovery_scenario(retained_text));
        session.set_clock(Arc::new(FixedClock::new(prepared_ms)));
        let prepared = session
            .prepare_new_session()
            .expect("prepare fresh session");
        let facts = prepared.facts().clone();
        let new_native = world.tessik_home().join(&facts.native_session_file);
        assert!(new_native.is_file());

        let renewal = tessik_core::RenewSessionRecord {
            previous_session_id: facts.previous_session_id.clone(),
            id: facts.id.clone(),
            kind: facts.kind,
            session_dir: facts.session_dir.clone(),
            native_session_file: facts.native_session_file.clone(),
            stamp: facts.stamp.clone(),
            prompt_hash: facts.prompt_hash.clone(),
            tools_hash: facts.tools_hash.clone(),
            cwd: facts.cwd.clone(),
            reason: tessik_contract::SessionRenewedReason::ContextOverflow,
            resume_failure: None,
            created_at_ms: facts.created_at_ms,
        };
        world
            .store
            .renew_session(renewal)
            .expect("commit renewal transaction");

        session
            .activate_new_session(prepared)
            .expect("activate prepared session");

        assert!(wait_for_dead(old_pid, Duration::from_secs(5)));
        assert_eq!(session.session_id(), facts.id);
        assert_eq!(session.session_dir(), "sess-fresh-activate");
        assert!(session.is_spawned());
        let new_observation = read_observation(&observation_path(&session));
        let new_pid = observation_pid(&new_observation);
        assert_ne!(new_pid, old_pid);
        assert!(pid_alive(new_pid));

        let old_row = world
            .store
            .get_session("sess-fresh-activate")
            .expect("read old row")
            .expect("old row");
        assert_eq!(old_row.status, SessionRowStatus::Closed);
        let new_row = world
            .store
            .get_session(&facts.id)
            .expect("read new row")
            .expect("new row");
        assert_eq!(new_row.status, SessionRowStatus::Open);
        assert_eq!(new_row.native_session_file, facts.native_session_file);
        assert_eq!(new_row.stamp, facts.stamp);
        assert_eq!(new_row.prompt_hash, facts.prompt_hash);
        assert_eq!(new_row.tools_hash, facts.tools_hash);
        assert_eq!(new_row.cwd, facts.cwd);
        assert_eq!(new_row.created_at_ms, prepared_ms);
        let events = world
            .store
            .events(&EventsQuery {
                limit: 100,
                ..EventsQuery::default()
            })
            .expect("events");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, tessik_contract::EVENT_SESSION_RENEWED);
        assert_eq!(
            events[0].payload.fields.get("reason"),
            Some(&json!("context_overflow"))
        );

        let busy = expected(json!({"type": "session_status", "content": {"state": "busy"}}));
        let recovered = expected(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-recovered",
                "blocks": [{"type": "text", "content": {"text": "Recovered."}}],
                "stopReason": "stop",
            },
        }));
        let idle = expected(json!({"type": "session_status", "content": {"state": "idle"}}));
        assert_eq!(next_checked(&mut session), busy);
        assert_eq!(next_checked(&mut session), recovered.clone());
        assert_eq!(next_checked(&mut session), idle);
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));

        let persisted = transcript_events(&transcript);
        let original_user = persisted
            .iter()
            .filter(|event| matches!(event, SessionEvent::UserMessage(_)))
            .count();
        assert_eq!(
            original_user, 1,
            "retry must not duplicate the persisted user_message"
        );
        assert_eq!(persisted.last(), Some(&recovered));

        let observation_after = read_observation(&observation_path(&session));
        let prompts: Vec<Value> = observation_after["lifecycle"]["controlCommands"]
            .as_array()
            .expect("controlCommands array")
            .iter()
            .filter(|command| command["type"] == "prompt")
            .map(|command| command["message"].clone())
            .collect();
        assert_eq!(prompts, vec![json!(retained_text)]);

        stop_session(&mut session);
    }

    #[test]
    fn failed_preparation_disposes_child_and_removes_new_native_file() {
        let world = TestWorld::new();
        let mut session = world.open(
            "sess-fresh-failed-prepare",
            SessionProfile::mind(),
            host_tools(),
            PROMPT,
            None,
            None,
        );
        world.write_scenario(&session, &json!({}));
        session.prompt("start").expect("initial prompt");
        let old_pid = observation_pid(&read_observation(&observation_path(&session)));
        let old_row = world
            .store
            .get_session("sess-fresh-failed-prepare")
            .expect("read row")
            .expect("old row");
        assert_eq!(
            native_dir_entries(&session),
            vec!["native-1.jsonl".to_string()]
        );

        world.write_scenario(&session, &json!({"omitSessionFile": true}));
        let error = session
            .prepare_new_session()
            .err()
            .expect("missing sessionFile fails preparation");
        assert!(matches!(
            error,
            tessik_agent::launch::LaunchError::Rpc(
                tessik_agent::rpc::error::RpcFailure::CapabilityMismatch {
                    detail: tessik_agent::rpc::error::CapabilityMismatchDetail::InvalidSurface { .. },
                }
            )
        ));
        let failed_observation = read_observation(&observation_path(&session));
        let failed_pid = observation_pid(&failed_observation);
        assert_ne!(failed_pid, old_pid);
        assert!(
            wait_for_dead(failed_pid, Duration::from_secs(5)),
            "failed preparation must dispose the fresh child"
        );
        assert_eq!(
            native_dir_entries(&session),
            vec!["native-1.jsonl".to_string()],
            "failed preparation must remove the uncommitted native file"
        );
        assert!(pid_alive(old_pid));
        assert!(session.is_spawned());
        assert_eq!(session.session_id(), "sess-fresh-failed-prepare");
        assert_eq!(
            world
                .store
                .get_session("sess-fresh-failed-prepare")
                .expect("read row")
                .expect("old row"),
            old_row
        );
        assert_eq!(world.event_count(), 0);
        assert_eq!(world.session_count(), 1);
        stop_session(&mut session);
    }

    #[test]
    fn activating_a_generation_on_another_session_discards_it_and_fails_closed() {
        let world = TestWorld::new();
        let mut session_a = world.open(
            "sess-mismatch-a",
            SessionProfile::mind(),
            host_tools(),
            PROMPT,
            None,
            None,
        );
        world.write_scenario(&session_a, &json!({}));
        session_a.prompt("start a").expect("prompt a");
        let old_a_pid = observation_pid(&read_observation(&observation_path(&session_a)));
        let old_a_row = world
            .store
            .get_session("sess-mismatch-a")
            .expect("read row a")
            .expect("row a");

        let mut session_b = world.open(
            "sess-mismatch-b",
            SessionProfile::mind(),
            host_tools(),
            PROMPT,
            None,
            None,
        );
        world.write_scenario(&session_b, &json!({}));
        session_b.prompt("start b").expect("prompt b");
        let old_b_row = world
            .store
            .get_session("sess-mismatch-b")
            .expect("read row b")
            .expect("row b");
        let b_native = world.tessik_home().join(&old_b_row.native_session_file);
        let events_before = world.event_count();

        let prepared = session_a
            .prepare_new_session()
            .expect("prepare from session a");
        let facts = prepared.facts().clone();
        let new_a_native = world.tessik_home().join(&facts.native_session_file);
        let new_pid = observation_pid(&read_observation(&observation_path(&session_a)));
        assert!(new_a_native.is_file());

        let error = session_b
            .activate_new_session(prepared)
            .expect_err("generation for another session must fail closed");
        assert_eq!(
            error,
            tessik_agent::session::SessionCommandError::Launch(
                tessik_agent::launch::LaunchError::PreparedSessionMismatch
            )
        );
        assert!(wait_for_dead(new_pid, Duration::from_secs(5)));
        assert!(!new_a_native.exists());
        assert_eq!(
            native_dir_entries(&session_a),
            vec!["native-1.jsonl".to_string()]
        );
        assert!(pid_alive(old_a_pid));
        assert_eq!(session_b.session_id(), "sess-mismatch-b");
        assert_eq!(session_b.session_dir(), "sess-mismatch-b");
        assert!(session_b.is_spawned());
        assert!(b_native.is_file());
        assert_eq!(
            world
                .store
                .get_session("sess-mismatch-a")
                .expect("read row a")
                .expect("row a"),
            old_a_row
        );
        assert_eq!(
            world
                .store
                .get_session("sess-mismatch-b")
                .expect("read row b")
                .expect("row b"),
            old_b_row
        );
        assert_eq!(world.event_count(), events_before);
        assert_eq!(world.session_count(), 2);
        stop_session(&mut session_a);
        stop_session(&mut session_b);
    }

    #[test]
    fn drone_fresh_generation_keeps_kind_worktree_and_drone_id() {
        let world = TestWorld::new();
        let worktree = world.dir.path().join("worktree-drone-fresh");
        fs::create_dir_all(&worktree).expect("worktree");
        let retained_text = "retry drone turn";
        let mut session = world.open(
            "sess-drone-fresh",
            SessionProfile::drone(),
            host_tools(),
            PROMPT,
            Some(&worktree),
            Some("drone-fresh-id"),
        );
        let transcript = session.prepared().paths().transcript_path.clone();
        world.write_scenario(&session, &failing_turn_scenario(retained_text));
        session.prompt(retained_text).expect("initial drone prompt");
        finish_failed_turn(&mut session, &transcript, retained_text);

        world.write_scenario(&session, &recovery_scenario(retained_text));
        let prepared = session
            .prepare_new_session()
            .expect("prepare drone generation");
        let facts = prepared.facts().clone();
        assert_eq!(facts.kind, SessionKind::Drone);
        assert_eq!(facts.session_dir, "sess-drone-fresh");
        assert_eq!(facts.cwd, worktree.to_string_lossy());
        assert_eq!(
            facts.native_session_file,
            "sessions/sess-drone-fresh/omp/native-2.jsonl"
        );

        let renewal = tessik_core::RenewSessionRecord {
            previous_session_id: facts.previous_session_id.clone(),
            id: facts.id.clone(),
            kind: facts.kind,
            session_dir: facts.session_dir.clone(),
            native_session_file: facts.native_session_file.clone(),
            stamp: facts.stamp.clone(),
            prompt_hash: facts.prompt_hash.clone(),
            tools_hash: facts.tools_hash.clone(),
            cwd: facts.cwd.clone(),
            reason: tessik_contract::SessionRenewedReason::ContextOverflow,
            resume_failure: None,
            created_at_ms: facts.created_at_ms,
        };
        world
            .store
            .renew_session(renewal)
            .expect("commit drone renewal");
        session
            .activate_new_session(prepared)
            .expect("activate drone generation");

        let new_row = world
            .store
            .get_session(&facts.id)
            .expect("read new row")
            .expect("new row");
        assert_eq!(new_row.kind, SessionKind::Drone);
        assert_eq!(new_row.drone_id.as_deref(), Some("drone-fresh-id"));
        assert_eq!(new_row.cwd, worktree.to_string_lossy());
        assert_eq!(new_row.session_dir, "sess-drone-fresh");
        let observation = read_observation(&observation_path(&session));
        assert_eq!(
            observation["flags"]["cwd"].as_str(),
            Some(worktree.to_string_lossy().as_ref())
        );
        assert_eq!(
            observation["flags"]["sessionDir"].as_str(),
            Some(
                session
                    .prepared()
                    .paths()
                    .native_session_dir
                    .to_string_lossy()
                    .as_ref()
            )
        );
        let busy = expected(json!({"type": "session_status", "content": {"state": "busy"}}));
        let recovered = expected(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-recovered",
                "blocks": [{"type": "text", "content": {"text": "Recovered."}}],
                "stopReason": "stop",
            },
        }));
        let idle = expected(json!({"type": "session_status", "content": {"state": "idle"}}));
        assert_eq!(next_checked(&mut session), busy);
        assert_eq!(next_checked(&mut session), recovered);
        assert_eq!(next_checked(&mut session), idle);
        let persisted = transcript_events(&transcript);
        assert_eq!(
            persisted
                .iter()
                .filter(|event| matches!(event, SessionEvent::UserMessage(_)))
                .count(),
            1
        );
        stop_session(&mut session);
    }

    #[test]
    fn failed_new_session_retry_attributes_failure_and_retains_turn_without_dup_user_message() {
        let world = TestWorld::new();
        let retained_text = "retry after context overflow";
        let mut session = world.open(
            "sess-fresh-retry-failure",
            SessionProfile::mind(),
            host_tools(),
            PROMPT,
            None,
            None,
        );
        let transcript = session.prepared().paths().transcript_path.clone();
        world.write_scenario(&session, &failing_turn_scenario(retained_text));
        session.prompt(retained_text).expect("initial prompt");
        finish_failed_turn(&mut session, &transcript, retained_text);

        world.write_scenario(
            &session,
            &json!({
                "onCommandSequence": {
                    "prompt": [
                        [
                            emit(json!({"type": "turn_start"})),
                            emit(json!({
                                "type": "message_end",
                                "messageId": "msg-wire-retry-duplicate",
                                "message": {
                                    "role": "user",
                                    "content": [{"type": "text", "text": retained_text}],
                                },
                            })),
                            emit(json!({
                                "type": "prompt_result",
                                "messageId": "msg-wire-retry-failed",
                                "status": "error",
                                "error": {
                                    "stopReason": "error",
                                    "errorStatus": 400,
                                    "errorId": 8388608,
                                    "retryable": false,
                                    "errorMessage": "context overflow",
                                },
                                "sessionSettled": true,
                            })),
                        ],
                        [
                            emit(json!({"type": "turn_start"})),
                            emit(json!({
                                "type": "message_end",
                                "messageId": "msg-wire-second-duplicate",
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
                                "messageId": "msg-wire-second-success",
                                "status": "success",
                                "sessionSettled": true,
                            })),
                        ],
                    ],
                },
            }),
        );
        let prepared = session
            .prepare_new_session()
            .expect("prepare fresh session");
        let facts = prepared.facts().clone();
        world
            .store
            .renew_session(tessik_core::RenewSessionRecord {
                previous_session_id: facts.previous_session_id.clone(),
                id: facts.id.clone(),
                kind: facts.kind,
                session_dir: facts.session_dir.clone(),
                native_session_file: facts.native_session_file.clone(),
                stamp: facts.stamp.clone(),
                prompt_hash: facts.prompt_hash.clone(),
                tools_hash: facts.tools_hash.clone(),
                cwd: facts.cwd.clone(),
                reason: tessik_contract::SessionRenewedReason::ContextOverflow,
                resume_failure: None,
                created_at_ms: facts.created_at_ms,
            })
            .expect("commit renewal");
        session
            .activate_new_session(prepared)
            .expect("activate prepared session");

        let busy = expected(json!({"type": "session_status", "content": {"state": "busy"}}));
        let retry_failed = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-original",
                "stopReason": "error",
                "errorStatus": 400,
                "errorId": 8388608,
                "retryable": false,
                "errorMessage": "context overflow",
            },
        }));
        let idle = expected(json!({"type": "session_status", "content": {"state": "idle"}}));
        assert_eq!(next_checked(&mut session), busy);
        assert_eq!(next_checked(&mut session), retry_failed.clone());
        assert_eq!(next_checked(&mut session), idle.clone());

        session
            .retry_last_turn()
            .expect("retained failed turn survives the new session");
        let recovered = expected(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-recovered",
                "blocks": [{"type": "text", "content": {"text": "Recovered."}}],
                "stopReason": "stop",
            },
        }));
        assert_eq!(next_checked(&mut session), busy);
        assert_eq!(next_checked(&mut session), recovered.clone());
        assert_eq!(next_checked(&mut session), idle);

        let persisted = transcript_events(&transcript);
        assert_eq!(
            persisted
                .iter()
                .filter(|event| matches!(event, SessionEvent::UserMessage(_)))
                .count(),
            1,
            "retry and later explicit retry must not duplicate user_message"
        );
        assert_eq!(persisted.last(), Some(&recovered));
        assert_eq!(
            persisted
                .iter()
                .filter(|event| matches!(event, SessionEvent::TurnFailed(_)))
                .count(),
            2
        );
        stop_session(&mut session);
    }
}
