//! Real-spawn acceptance tests for TES-68 Session resume, renewal, and
//! one-time fresh retry against a real `Store` ledger and the scripted
//! `tessik-omp-standin` child.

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
        HostEnvironment, LaunchError, SessionModel, SessionPaths, SessionProfile, SessionRequest,
        compute_resume_stamp,
    };
    use tessik_agent::omp::{OmpCapabilities, VerifiedOmpBinary};
    use tessik_agent::rpc::connection::{DisposeOptions, DisposeTiming};
    use tessik_agent::rpc::error::{CapabilityMismatchDetail, RpcFailure};
    use tessik_agent::rpc::limits::RpcLimits;
    use tessik_agent::session::{
        Session, SessionClock, SessionClockError, SessionCommandError, SessionEventError,
        SessionState,
    };
    use tessik_contract::{
        ActorKind, EVENT_SESSION_RENEWED, Provider, SessionEvent, SessionKind,
        SessionRenewedReason, SessionRenewedResumeFailure, SessionStatusState,
    };
    use tessik_core::keychain::{Keychain, KeychainError};
    use tessik_core::secret::Secret;
    use tessik_core::{
        HostToolHandler, HostToolScope, OpenSessionRecord, SessionLedgerError, SessionRowStatus,
    };
    use tessik_store::{EventsQuery, Store, StoredEvent};

    const STANDIN_PATH: &str = env!("CARGO_BIN_EXE_tessik-omp-standin");
    const OMP_VERSION: &str = "18.12.6";
    const PROMPT: &str = "resume system prompt";

    struct FakeKeychain {
        entries: BTreeMap<String, Secret>,
    }

    impl FakeKeychain {
        fn new() -> Self {
            let mut entries = BTreeMap::new();
            entries.insert(
                "deepseek".to_string(),
                Secret::new("sk-session-resume-sentinel-7a3f9c2e1b"),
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
        fn try_open_with_drone_id(
            &self,
            session_id: &str,
            profile: SessionProfile,
            host_tools: Vec<Value>,
            system_prompt: &str,
            drone_cwd: Option<&Path>,
            drone_id: Option<&str>,
        ) -> Result<Session<'_>, LaunchError> {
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
                    task_id: "task-resume".to_string(),
                    drone_id: "drone-resume".to_string(),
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
        }

        #[allow(clippy::too_many_arguments)]
        fn open_with_drone_id(
            &self,
            session_id: &str,
            profile: SessionProfile,
            host_tools: Vec<Value>,
            system_prompt: &str,
            drone_cwd: Option<&Path>,
            drone_id: Option<&str>,
        ) -> Session<'_> {
            self.try_open_with_drone_id(
                session_id,
                profile,
                host_tools,
                system_prompt,
                drone_cwd,
                drone_id,
            )
            .expect("open session")
        }

        #[allow(clippy::too_many_arguments)]
        fn open(
            &self,
            session_id: &str,
            profile: SessionProfile,
            host_tools: Vec<Value>,
            system_prompt: &str,
            drone_cwd: Option<&Path>,
        ) -> Session<'_> {
            self.open_with_drone_id(
                session_id,
                profile,
                host_tools,
                system_prompt,
                drone_cwd,
                None,
            )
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

        fn renewed_events(&self) -> Vec<StoredEvent> {
            self.store
                .events(&EventsQuery {
                    limit: 100,
                    ..EventsQuery::default()
                })
                .expect("read events")
                .into_iter()
                .filter(|event| event.event_type == EVENT_SESSION_RENEWED)
                .collect()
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
        HostEnvironment::new("Resume Author", "resume@example.test", "Resume Committer")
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

    fn changed_host_tools() -> Vec<Value> {
        let mut tools = host_tools();
        tools.push(json!({
            "name": "submit_report",
            "description": "Submit a report",
            "parameters": {
                "type": "object",
                "properties": {"summary": {"type": "string"}},
                "required": ["summary"],
            },
        }));
        tools
    }

    const EVENT_TIMEOUT: Duration = Duration::from_secs(5);

    fn emit(frame: Value) -> Value {
        json!({"op": "emit", "frame": frame})
    }

    fn expected_event(value: Value) -> SessionEvent {
        serde_json::from_value(value).expect("event literal")
    }

    fn stop_session(session: &mut Session<'_>) {
        if session.is_spawned() {
            let outcome = session.dispose_gracefully(DisposeOptions {
                send_abort: false,
                timing: DisposeTiming::default(),
            });
            assert!(outcome.exited, "stand-in must exit on stdin close");
        }
        session.dispose();
    }

    fn assert_renewed_event(
        event: &StoredEvent,
        previous: &str,
        current: &str,
        reason: SessionRenewedReason,
        drone_id: Option<&str>,
        resume_failure: Option<&str>,
    ) {
        assert_eq!(event.event_type, EVENT_SESSION_RENEWED);
        assert_eq!(event.actor.kind, ActorKind::Host);
        assert_eq!(event.refs.session_id.as_deref(), Some(current));
        assert_eq!(event.refs.drone_id.as_deref(), drone_id);
        assert_eq!(
            event
                .payload
                .fields
                .get("previousSessionId")
                .and_then(Value::as_str),
            Some(previous)
        );
        assert_eq!(
            event
                .payload
                .fields
                .get("sessionId")
                .and_then(Value::as_str),
            Some(current)
        );
        assert_eq!(
            event.payload.fields.get("reason").and_then(Value::as_str),
            Some(reason.as_str())
        );
        match resume_failure {
            Some(expected) => assert_eq!(
                event
                    .payload
                    .fields
                    .get("resumeFailure")
                    .and_then(Value::as_str),
                Some(expected),
                "renewed event must record the typed resume failure cause"
            ),
            None => assert!(
                !event.payload.fields.contains_key("resumeFailure"),
                "renewal not caused by a failed resume must omit resumeFailure"
            ),
        }
    }

    #[test]
    fn initial_fresh_open_creates_open_row_and_native_file_without_renewal_event() {
        let world = TestWorld::new();
        let tools = host_tools();
        let mut session = world.open(
            "sess-initial",
            SessionProfile::mind(),
            tools.clone(),
            PROMPT,
            None,
        );
        world.write_scenario(&session, &json!({}));
        assert_eq!(session.state(), SessionState::Prepared);
        assert!(!session.is_spawned());
        assert!(
            world
                .store
                .get_session("sess-initial")
                .expect("read row")
                .is_none(),
            "opening a Session must not write a ledger row before a child starts"
        );
        session.prompt("start").expect("initial fresh open");

        assert_eq!(session.state(), SessionState::Started);
        assert_eq!(session.session_id(), "sess-initial");
        assert_eq!(session.session_dir(), "sess-initial");

        let row = world
            .store
            .get_session("sess-initial")
            .expect("read row")
            .expect("row exists");
        let stamp = compute_resume_stamp(PROMPT, &SessionProfile::mind(), &tools).expect("stamp");
        assert_eq!(row.id, "sess-initial");
        assert_eq!(row.kind, SessionKind::Mind);
        assert_eq!(row.drone_id, None);
        assert_eq!(row.session_dir, "sess-initial");
        assert_eq!(
            row.native_session_file,
            "sessions/sess-initial/omp/native-1.jsonl"
        );
        assert_eq!(row.stamp, stamp.stamp);
        assert_eq!(row.prompt_hash, stamp.prompt_hash);
        assert_eq!(row.tools_hash, stamp.tools_hash);
        assert_eq!(
            row.cwd,
            session.prepared().cwd().to_string_lossy().into_owned()
        );
        assert_eq!(row.status, SessionRowStatus::Open);
        assert_eq!(row.closed_at_ms, None);

        let native = world.tessik_home().join(&row.native_session_file);
        assert!(native.is_file());
        let header: Value =
            serde_json::from_str(fs::read_to_string(&native).expect("native text").trim())
                .expect("native header JSON");
        assert_eq!(header["type"], "session");

        assert!(world.renewed_events().is_empty());

        stop_session(&mut session);
        let history = world.read_history();
        assert_eq!(history.len(), 1);
        assert!(history[0]["flags"]["resume"].is_null());
    }

    #[test]
    fn matching_stamp_and_cwd_resumes_same_native_file_without_renewal() {
        let world = TestWorld::new();
        let tools = host_tools();
        let native_path;
        let native_bytes;
        let row_before;
        {
            let mut session = world.open(
                "sess-resume",
                SessionProfile::mind(),
                tools.clone(),
                PROMPT,
                None,
            );
            world.write_scenario(&session, &json!({}));
            session.prompt("start").expect("fresh start");
            row_before = world
                .store
                .get_session("sess-resume")
                .expect("read row")
                .expect("row");
            native_path = world.tessik_home().join(&row_before.native_session_file);
            native_bytes = fs::read(&native_path).expect("native bytes");
            stop_session(&mut session);
        }

        {
            let mut session =
                world.open("sess-resume", SessionProfile::mind(), tools, PROMPT, None);
            assert_eq!(session.session_id(), "sess-resume");
            session.prompt("start").expect("matching resume");
            assert_eq!(session.session_id(), "sess-resume");
            assert_eq!(session.session_dir(), "sess-resume");
            stop_session(&mut session);
        }

        let row_after = world
            .store
            .get_session("sess-resume")
            .expect("read row")
            .expect("row");
        assert_eq!(row_after, row_before);
        assert_eq!(fs::read(&native_path).expect("native bytes"), native_bytes);
        assert!(world.renewed_events().is_empty());

        let history = world.read_history();
        assert_eq!(history.len(), 2);
        assert!(history[0]["flags"]["resume"].is_null());
        assert_eq!(
            history[1]["flags"]["resume"].as_str(),
            Some(native_path.to_string_lossy().as_ref())
        );
        let mut entries: Vec<_> = fs::read_dir(native_path.parent().expect("native parent"))
            .expect("native dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        entries.sort();
        assert_eq!(entries, vec![std::ffi::OsString::from("native-1.jsonl")]);
    }

    #[test]
    fn prompt_change_renews_with_prompt_changed_and_new_row_resumes_new_file() {
        let world = TestWorld::new();
        let tools = host_tools();
        let old_id = "sess-prompt";
        let old_native;
        let old_bytes;
        {
            let mut session = world.open(
                old_id,
                SessionProfile::mind(),
                tools.clone(),
                "prompt one",
                None,
            );
            world.write_scenario(&session, &json!({}));
            session.prompt("start").expect("fresh start");
            let row = world
                .store
                .get_session(old_id)
                .expect("read row")
                .expect("row");
            old_native = world.tessik_home().join(&row.native_session_file);
            old_bytes = fs::read(&old_native).expect("native bytes");
            stop_session(&mut session);
        }

        let new_id;
        let row2;
        {
            let mut session = world.open(
                old_id,
                SessionProfile::mind(),
                tools.clone(),
                "prompt two",
                None,
            );
            session.prompt("start").expect("prompt renewal");
            new_id = session.session_id().to_owned();
            assert_eq!(session.session_dir(), old_id);
            row2 = world
                .store
                .get_session(&new_id)
                .expect("read new row")
                .expect("new row");
            stop_session(&mut session);
        }

        assert_ne!(new_id, old_id);
        let row1 = world
            .store
            .get_session(old_id)
            .expect("read old row")
            .expect("old row");
        assert_eq!(row1.status, SessionRowStatus::Closed);
        assert!(row1.closed_at_ms.is_some());
        assert_eq!(row2.status, SessionRowStatus::Open);
        assert_eq!(row2.id, new_id);
        assert_eq!(row2.kind, SessionKind::Mind);
        assert_eq!(row2.session_dir, old_id);
        assert_eq!(
            row2.native_session_file,
            format!("sessions/{old_id}/omp/native-2.jsonl")
        );
        assert_eq!(row2.cwd, row1.cwd);
        assert!(row2.created_at_ms >= row1.created_at_ms);

        let old_stamp =
            compute_resume_stamp("prompt one", &SessionProfile::mind(), &tools).expect("stamp");
        let new_stamp =
            compute_resume_stamp("prompt two", &SessionProfile::mind(), &tools).expect("stamp");
        assert_eq!(row1.stamp, old_stamp.stamp);
        assert_eq!(row2.stamp, new_stamp.stamp);
        assert_eq!(row2.prompt_hash, new_stamp.prompt_hash);
        assert_eq!(row2.tools_hash, new_stamp.tools_hash);
        assert_ne!(row2.prompt_hash, row1.prompt_hash);
        assert_eq!(row2.tools_hash, row1.tools_hash);

        let new_native = world.tessik_home().join(&row2.native_session_file);
        assert!(new_native.is_file());
        assert_eq!(fs::read(&old_native).expect("old native"), old_bytes);

        let events = world.renewed_events();
        assert_eq!(events.len(), 1);
        assert_renewed_event(
            &events[0],
            old_id,
            &new_id,
            SessionRenewedReason::PromptChanged,
            None,
            None,
        );

        let history = world.read_history();
        assert_eq!(history.len(), 2);
        assert!(
            history[1]["flags"]["resume"].is_null(),
            "prompt renewal must spawn fresh without --resume"
        );
        let expected_dir = world
            .tessik_home()
            .join("sessions")
            .join(old_id)
            .join("omp");
        assert_eq!(
            history[1]["flags"]["sessionDir"].as_str(),
            Some(expected_dir.to_string_lossy().as_ref())
        );

        {
            let mut session =
                world.open(&new_id, SessionProfile::mind(), tools, "prompt two", None);
            session.prompt("start").expect("resume new open row");
            assert_eq!(session.session_id(), new_id);
            assert_eq!(session.session_dir(), old_id);
            stop_session(&mut session);
        }

        assert_eq!(world.renewed_events().len(), 1);
        assert_eq!(
            world
                .store
                .get_session(old_id)
                .expect("read old row")
                .expect("old row")
                .status,
            SessionRowStatus::Closed
        );
        assert_eq!(
            world
                .store
                .get_session(&new_id)
                .expect("read new row")
                .expect("new row"),
            row2
        );
        let history = world.read_history();
        assert_eq!(history.len(), 3);
        assert_eq!(
            history[2]["flags"]["resume"].as_str(),
            Some(new_native.to_string_lossy().as_ref())
        );
        assert!(old_native.is_file());
    }

    #[test]
    fn host_tool_surface_change_renews_with_tools_changed() {
        let world = TestWorld::new();
        let old_id = "sess-tools";
        let old_native;
        let old_bytes;
        {
            let mut session =
                world.open(old_id, SessionProfile::mind(), host_tools(), PROMPT, None);
            world.write_scenario(&session, &json!({}));
            session.prompt("start").expect("fresh start");
            let row = world
                .store
                .get_session(old_id)
                .expect("read row")
                .expect("row");
            old_native = world.tessik_home().join(&row.native_session_file);
            old_bytes = fs::read(&old_native).expect("native bytes");
            stop_session(&mut session);
        }

        let tools = changed_host_tools();
        let mut session = world.open(old_id, SessionProfile::mind(), tools.clone(), PROMPT, None);
        session.prompt("start").expect("tools renewal");
        let new_id = session.session_id().to_owned();
        let row2 = world
            .store
            .get_session(&new_id)
            .expect("read new row")
            .expect("new row");
        stop_session(&mut session);

        assert_ne!(new_id, old_id);
        let row1 = world
            .store
            .get_session(old_id)
            .expect("read old row")
            .expect("old row");
        assert_eq!(row1.status, SessionRowStatus::Closed);
        assert_eq!(row2.status, SessionRowStatus::Open);
        assert_eq!(row2.session_dir, old_id);
        assert_eq!(
            row2.native_session_file,
            format!("sessions/{old_id}/omp/native-2.jsonl")
        );
        let new_stamp =
            compute_resume_stamp(PROMPT, &SessionProfile::mind(), &tools).expect("stamp");
        assert_eq!(row2.stamp, new_stamp.stamp);
        assert_eq!(row2.tools_hash, new_stamp.tools_hash);
        assert_ne!(row2.tools_hash, row1.tools_hash);
        assert_eq!(row2.prompt_hash, row1.prompt_hash);
        assert_eq!(fs::read(&old_native).expect("old native"), old_bytes);

        let events = world.renewed_events();
        assert_eq!(events.len(), 1);
        assert_renewed_event(
            &events[0],
            old_id,
            &new_id,
            SessionRenewedReason::ToolsChanged,
            None,
            None,
        );
        let history = world.read_history();
        assert_eq!(history.len(), 2);
        assert!(history[1]["flags"]["resume"].is_null());
    }

    #[test]
    fn drone_worktree_cwd_change_renews_with_worktree_changed_not_tools_changed() {
        let world = TestWorld::new();
        let worktree_a = world.dir.path().join("worktree-a");
        let worktree_b = world.dir.path().join("worktree-b");
        fs::create_dir_all(&worktree_a).expect("worktree a");
        fs::create_dir_all(&worktree_b).expect("worktree b");
        let tools = host_tools();
        let id = "sess-worktree";
        let old_native;
        let old_bytes;
        {
            let mut session = world.open(
                id,
                SessionProfile::drone(),
                tools.clone(),
                PROMPT,
                Some(&worktree_a),
            );
            world.write_scenario(&session, &json!({}));
            session.prompt("start").expect("fresh start");
            let row = world.store.get_session(id).expect("read row").expect("row");
            assert_eq!(row.kind, SessionKind::Drone);
            old_native = world.tessik_home().join(&row.native_session_file);
            old_bytes = fs::read(&old_native).expect("native bytes");
            stop_session(&mut session);
        }

        let mut session = world.open(
            id,
            SessionProfile::drone(),
            tools.clone(),
            PROMPT,
            Some(&worktree_b),
        );
        session.prompt("start").expect("worktree renewal");
        let new_id = session.session_id().to_owned();
        let row2 = world
            .store
            .get_session(&new_id)
            .expect("read new row")
            .expect("new row");
        stop_session(&mut session);

        assert_ne!(new_id, id);
        let row1 = world
            .store
            .get_session(id)
            .expect("read old row")
            .expect("old row");
        assert_eq!(row1.status, SessionRowStatus::Closed);
        assert_eq!(row1.drone_id, None);
        assert_eq!(row2.drone_id, None);
        assert_eq!(row2.status, SessionRowStatus::Open);
        assert_eq!(row2.session_dir, id);
        assert_eq!(row2.cwd, worktree_b.to_string_lossy().into_owned());
        assert_ne!(row1.cwd, row2.cwd);
        // The stamp excludes cwd, so the reason must distinguish worktree
        // changes from tool surface changes.
        assert_eq!(row2.stamp, row1.stamp);
        assert_eq!(row2.prompt_hash, row1.prompt_hash);
        assert_eq!(row2.tools_hash, row1.tools_hash);
        assert_eq!(fs::read(&old_native).expect("old native"), old_bytes);

        let events = world.renewed_events();
        assert_eq!(events.len(), 1);
        assert_renewed_event(
            &events[0],
            id,
            &new_id,
            SessionRenewedReason::WorktreeChanged,
            None,
            None,
        );
        let history = world.read_history();
        assert_eq!(history.len(), 2);
        assert!(history[1]["flags"]["resume"].is_null());
    }

    #[test]
    fn missing_native_file_renews_with_file_missing() {
        let world = TestWorld::new();
        let tools = host_tools();
        let id = "sess-missing";
        let profile = SessionProfile::mind();
        let tessik_home = world.tessik_home();
        let paths = SessionPaths::for_session(&tessik_home, id).expect("paths");
        let stamp = compute_resume_stamp(PROMPT, &profile, &tools).expect("stamp");
        world
            .store
            .open_session(OpenSessionRecord {
                id: id.to_string(),
                kind: SessionKind::Mind,
                drone_id: None,
                session_dir: id.to_string(),
                native_session_file: format!("sessions/{id}/omp/ghost.jsonl"),
                stamp: stamp.stamp,
                prompt_hash: stamp.prompt_hash,
                tools_hash: stamp.tools_hash,
                cwd: paths.scratch_cwd.to_string_lossy().into_owned(),
                created_at_ms: 1_600_000_000_000,
            })
            .expect("seed open row with missing native file");

        let mut session = world.open(id, profile, tools, PROMPT, None);
        world.write_scenario(&session, &json!({}));
        session.prompt("start").expect("missing file renewal");
        let new_id = session.session_id().to_owned();
        let new_row = world
            .store
            .get_session(&new_id)
            .expect("read new row")
            .expect("new row");
        stop_session(&mut session);

        assert_ne!(new_id, id);
        let old_row = world
            .store
            .get_session(id)
            .expect("read old row")
            .expect("old row");
        assert_eq!(old_row.status, SessionRowStatus::Closed);
        assert!(old_row.closed_at_ms.is_some());
        assert_eq!(new_row.status, SessionRowStatus::Open);
        assert_eq!(new_row.session_dir, id);
        assert_eq!(
            new_row.native_session_file,
            format!("sessions/{id}/omp/native-1.jsonl")
        );
        assert!(
            world
                .tessik_home()
                .join(&new_row.native_session_file)
                .is_file()
        );

        let events = world.renewed_events();
        assert_eq!(events.len(), 1);
        assert_renewed_event(
            &events[0],
            id,
            &new_id,
            SessionRenewedReason::FileMissing,
            None,
            None,
        );
        let history = world.read_history();
        assert_eq!(history.len(), 1);
        assert!(history[0]["flags"]["resume"].is_null());
    }

    #[test]
    fn corrupt_native_file_renews_with_file_corrupt_without_resume() {
        let world = TestWorld::new();
        let tools = host_tools();
        let id = "sess-corrupt";
        let native;
        {
            let mut session = world.open(id, SessionProfile::mind(), tools.clone(), PROMPT, None);
            world.write_scenario(&session, &json!({}));
            session.prompt("start").expect("fresh start");
            let row = world.store.get_session(id).expect("read row").expect("row");
            native = world.tessik_home().join(&row.native_session_file);
            stop_session(&mut session);
        }
        let corrupt_bytes = b"{\"type\":\"not-session\",\"id\":\"x\"}\n";
        fs::write(&native, corrupt_bytes).expect("corrupt native file");

        let mut session = world.open(id, SessionProfile::mind(), tools, PROMPT, None);
        session.prompt("start").expect("corrupt renewal");
        let new_id = session.session_id().to_owned();
        let new_row = world
            .store
            .get_session(&new_id)
            .expect("read new row")
            .expect("new row");
        stop_session(&mut session);

        assert_ne!(new_id, id);
        let old_row = world
            .store
            .get_session(id)
            .expect("read old row")
            .expect("old row");
        assert_eq!(old_row.status, SessionRowStatus::Closed);
        assert_eq!(new_row.status, SessionRowStatus::Open);
        assert_eq!(new_row.session_dir, id);
        assert_eq!(
            new_row.native_session_file,
            format!("sessions/{id}/omp/native-2.jsonl")
        );
        assert_eq!(
            fs::read(&native).expect("corrupt native retained"),
            corrupt_bytes
        );

        let events = world.renewed_events();
        assert_eq!(events.len(), 1);
        assert_renewed_event(
            &events[0],
            id,
            &new_id,
            SessionRenewedReason::FileCorrupt,
            None,
            None,
        );
        let history = world.read_history();
        assert_eq!(history.len(), 2);
        assert!(
            history[1]["flags"]["resume"].is_null(),
            "corrupt native file must be detected before --resume"
        );
    }

    #[test]
    fn failed_resume_retries_once_fresh_and_records_file_corrupt() {
        let world = TestWorld::new();
        let tools = host_tools();
        let id = "sess-fail-resume";
        let native1;
        let bytes1;
        {
            let mut session = world.open(id, SessionProfile::mind(), tools.clone(), PROMPT, None);
            world.write_scenario(&session, &json!({"failResume": true}));
            session
                .prompt("start")
                .expect("fresh start ignores failResume");
            let row = world.store.get_session(id).expect("read row").expect("row");
            native1 = world.tessik_home().join(&row.native_session_file);
            bytes1 = fs::read(&native1).expect("native bytes");
            stop_session(&mut session);
        }

        let new_id;
        let row2;
        {
            let mut session = world.open(id, SessionProfile::mind(), tools, PROMPT, None);
            session
                .prompt("start")
                .expect("failed resume retries once as fresh session");
            new_id = session.session_id().to_owned();
            row2 = world
                .store
                .get_session(&new_id)
                .expect("read new row")
                .expect("new row");
            stop_session(&mut session);
        }

        assert_ne!(new_id, id);
        let old_row = world
            .store
            .get_session(id)
            .expect("read old row")
            .expect("old row");
        assert_eq!(old_row.status, SessionRowStatus::Closed);
        assert_eq!(row2.status, SessionRowStatus::Open);
        assert_eq!(row2.session_dir, id);
        assert_eq!(
            row2.native_session_file,
            format!("sessions/{id}/omp/native-2.jsonl")
        );
        assert_eq!(fs::read(&native1).expect("old native retained"), bytes1);

        let events = world.renewed_events();
        assert_eq!(events.len(), 1);
        assert_renewed_event(
            &events[0],
            id,
            &new_id,
            SessionRenewedReason::FileCorrupt,
            None,
            Some(SessionRenewedResumeFailure::RpcProcessExited.as_str()),
        );

        let history = world.read_history();
        assert_eq!(
            history.len(),
            3,
            "initial fresh + one failed resume + one fresh retry"
        );
        assert!(history[0]["flags"]["resume"].is_null());
        assert_eq!(
            history[1]["flags"]["resume"].as_str(),
            Some(native1.to_string_lossy().as_ref())
        );
        assert_eq!(history[1]["lifecycle"]["exited"]["code"], 1);
        assert!(history[1]["lifecycle"]["ready"].is_null());
        assert!(history[2]["flags"]["resume"].is_null());
        assert_eq!(history[2]["lifecycle"]["exited"]["code"], 0);
        assert_eq!(
            history[2]["flags"]["sessionDir"],
            history[1]["flags"]["sessionDir"]
        );
    }

    #[test]
    fn guidance_edits_outside_stamp_inputs_do_not_renew() {
        let world = TestWorld::new();
        let tools = host_tools();
        let id = "sess-guidance";
        let native;
        let bytes;
        let coding_agent_dir;
        let row_before;
        {
            let mut session = world.open(id, SessionProfile::mind(), tools.clone(), PROMPT, None);
            world.write_scenario(&session, &json!({}));
            session.prompt("start").expect("fresh start");
            row_before = world.store.get_session(id).expect("read row").expect("row");
            native = world.tessik_home().join(&row_before.native_session_file);
            bytes = fs::read(&native).expect("native bytes");
            coding_agent_dir = session.prepared().paths().coding_agent_dir.clone();
            stop_session(&mut session);
        }

        // ADR-0013: runtime guidance is dynamic prose resolved per read and
        // never part of the static OMP system prompt or tool surface, so the
        // adapter resume-stamp inputs remain exactly prompt, tools, and kind.
        let write_runtime_guidance = |version: &str| {
            let skill_dir = coding_agent_dir.join("skills").join("standing-guidance");
            fs::create_dir_all(&skill_dir).expect("create skill dir");
            fs::write(
                coding_agent_dir.join("AGENTS.md"),
                format!("runtime guidance personal instructions {version}\n"),
            )
            .expect("write runtime instructions");
            fs::write(
                skill_dir.join("SKILL.md"),
                format!("runtime guidance skill {version}\n"),
            )
            .expect("write runtime skill");
            fs::write(
                coding_agent_dir.join("guidance.md"),
                format!("runtime guidance prose {version}\n"),
            )
            .expect("write runtime guidance");
        };
        write_runtime_guidance("v1");

        {
            let mut session = world.open(id, SessionProfile::mind(), tools.clone(), PROMPT, None);
            session.prompt("start").expect("guidance edit resumes");
            assert_eq!(session.session_id(), id);
            assert_eq!(session.session_dir(), id);
            stop_session(&mut session);
        }
        assert_eq!(fs::read(&native).expect("native bytes"), bytes);
        assert!(world.renewed_events().is_empty());
        assert_eq!(world.read_history().len(), 2);
        assert_eq!(
            world
                .store
                .get_open_session_by_dir(id)
                .expect("read open row")
                .expect("open row"),
            row_before
        );

        write_runtime_guidance("v2");
        {
            let mut session = world.open(id, SessionProfile::mind(), tools, PROMPT, None);
            session
                .prompt("start")
                .expect("second guidance edit resumes");
            assert_eq!(session.session_id(), id);
            stop_session(&mut session);
        }

        assert_eq!(fs::read(&native).expect("native bytes"), bytes);
        assert!(world.renewed_events().is_empty());
        assert_eq!(
            world.store.get_session(id).expect("read row").expect("row"),
            row_before
        );
        let history = world.read_history();
        assert_eq!(history.len(), 3);
        for entry in &history[1..] {
            assert_eq!(
                entry["flags"]["resume"].as_str(),
                Some(native.to_string_lossy().as_ref())
            );
        }
    }

    #[test]
    fn reopening_after_renewal_by_original_closed_id_finds_current_open_row() {
        let world = TestWorld::new();
        let tools = host_tools();
        let old_id = "sess-reopen-old";
        let old_native;
        let old_bytes;
        {
            let mut session = world.open(
                old_id,
                SessionProfile::mind(),
                tools.clone(),
                "prompt one",
                None,
            );
            world.write_scenario(&session, &json!({}));
            session.prompt("start").expect("fresh start");
            let row = world
                .store
                .get_session(old_id)
                .expect("read row")
                .expect("row");
            old_native = world.tessik_home().join(&row.native_session_file);
            old_bytes = fs::read(&old_native).expect("native bytes");
            stop_session(&mut session);
        }

        let new_id;
        let new_native;
        let row2;
        {
            let mut session = world.open(
                old_id,
                SessionProfile::mind(),
                tools.clone(),
                "prompt two",
                None,
            );
            session.prompt("start").expect("prompt renewal");
            new_id = session.session_id().to_owned();
            row2 = world
                .store
                .get_session(&new_id)
                .expect("read new row")
                .expect("new row");
            new_native = world.tessik_home().join(&row2.native_session_file);
            stop_session(&mut session);
        }
        assert_ne!(new_id, old_id);

        {
            let mut session = world.open(old_id, SessionProfile::mind(), tools, "prompt two", None);
            assert_eq!(session.session_id(), new_id);
            assert_eq!(session.session_dir(), old_id);
            session
                .prompt("start")
                .expect("reopen by original closed id resumes current open row");
            assert_eq!(session.session_id(), new_id);
            assert_eq!(session.session_dir(), old_id);
            stop_session(&mut session);
        }

        assert!(world.renewed_events().len() == 1);
        assert_eq!(
            world
                .store
                .get_session(old_id)
                .expect("read old row")
                .expect("old row")
                .status,
            SessionRowStatus::Closed
        );
        assert_eq!(
            world
                .store
                .get_session(&new_id)
                .expect("read new row")
                .expect("new row"),
            row2
        );
        assert_eq!(fs::read(&old_native).expect("old native"), old_bytes);
        let history = world.read_history();
        assert_eq!(history.len(), 3);
        assert_eq!(
            history[2]["flags"]["resume"].as_str(),
            Some(new_native.to_string_lossy().as_ref())
        );
    }

    #[test]
    fn drone_id_persists_on_open_renewal_and_renewed_event_refs() {
        let world = TestWorld::new();
        let tools = host_tools();
        let worktree = world.dir.path().join("drone-drone-id-worktree");
        fs::create_dir_all(&worktree).expect("worktree");
        let id = "sess-drone-id";
        let drone_id = "drone-entity-123";
        {
            let mut session = world.open_with_drone_id(
                id,
                SessionProfile::drone(),
                tools.clone(),
                "drone prompt one",
                Some(&worktree),
                Some(drone_id),
            );
            world.write_scenario(&session, &json!({}));
            session.prompt("start").expect("fresh drone start");
            let row = world.store.get_session(id).expect("read row").expect("row");
            assert_eq!(row.drone_id.as_deref(), Some(drone_id));
            stop_session(&mut session);
        }

        let new_id;
        let row2;
        {
            let mut session = world.open_with_drone_id(
                id,
                SessionProfile::drone(),
                tools,
                "drone prompt two",
                Some(&worktree),
                None,
            );
            session.prompt("start").expect("drone renewal");
            new_id = session.session_id().to_owned();
            row2 = world
                .store
                .get_session(&new_id)
                .expect("read new row")
                .expect("new row");
            stop_session(&mut session);
        }

        assert_ne!(new_id, id);
        assert_eq!(row2.drone_id.as_deref(), Some(drone_id));
        let events = world.renewed_events();
        assert_eq!(events.len(), 1);
        assert_renewed_event(
            &events[0],
            id,
            &new_id,
            SessionRenewedReason::PromptChanged,
            Some(drone_id),
            None,
        );
    }

    #[test]
    fn invalid_drone_id_refuses_typed_without_ledger_mutation() {
        let world = TestWorld::new();
        let worktree = world.dir.path().join("drone-invalid-id-worktree");
        fs::create_dir_all(&worktree).expect("worktree");
        let error = match world.try_open_with_drone_id(
            "sess-invalid-drone-id",
            SessionProfile::drone(),
            host_tools(),
            PROMPT,
            Some(&worktree),
            Some(""),
        ) {
            Err(error) => error,
            Ok(_) => panic!("empty drone id must be refused"),
        };
        assert_eq!(
            error,
            LaunchError::SessionLedger(SessionLedgerError::InvalidDroneId)
        );

        let error = match world.try_open_with_drone_id(
            "sess-invalid-drone-id",
            SessionProfile::drone(),
            host_tools(),
            PROMPT,
            Some(&worktree),
            Some("bad\nid"),
        ) {
            Err(error) => error,
            Ok(_) => panic!("control-character drone id must be refused"),
        };
        assert_eq!(
            error,
            LaunchError::SessionLedger(SessionLedgerError::InvalidDroneId)
        );
        assert!(
            world
                .store
                .get_session("sess-invalid-drone-id")
                .expect("read row")
                .is_none()
        );
        assert!(world.renewed_events().is_empty());
        assert!(world.read_history().is_empty());
    }

    #[test]
    fn injected_clock_determines_open_and_renewal_timestamps() {
        let world = TestWorld::new();
        let tools = host_tools();
        let id = "sess-clock-fixed";
        let initial_ms = 1_700_000_000_000;
        let renewed_ms = 1_700_000_004_000;
        {
            let mut session = world.open(
                id,
                SessionProfile::mind(),
                tools.clone(),
                "prompt one",
                None,
            );
            world.write_scenario(&session, &json!({}));
            session.set_clock(Arc::new(FixedClock::new(initial_ms)));
            session.prompt("start").expect("fresh start");
            let row = world.store.get_session(id).expect("read row").expect("row");
            assert_eq!(row.created_at_ms, initial_ms);
            stop_session(&mut session);
        }

        let new_id;
        {
            let mut session = world.open(id, SessionProfile::mind(), tools, "prompt two", None);
            session.set_clock(Arc::new(FixedClock::new(renewed_ms)));
            session.prompt("start").expect("prompt renewal");
            new_id = session.session_id().to_owned();
            stop_session(&mut session);
        }

        let row2 = world
            .store
            .get_session(&new_id)
            .expect("read new row")
            .expect("new row");
        assert_eq!(row2.created_at_ms, renewed_ms);
        let events = world.renewed_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].created_at_ms, renewed_ms);
    }

    #[test]
    fn failing_clock_refuses_typed_without_spawn_or_ledger_mutation() {
        let world = TestWorld::new();
        let mut session = world.open(
            "sess-clock-fail",
            SessionProfile::mind(),
            host_tools(),
            PROMPT,
            None,
        );
        world.write_scenario(&session, &json!({}));
        session.set_clock(Arc::new(FailingClock(SessionClockError::Unavailable)));
        let error = session
            .prompt("start")
            .expect_err("failing clock must refuse typed");
        assert_eq!(
            error,
            SessionCommandError::Launch(LaunchError::Clock(SessionClockError::Unavailable))
        );
        assert!(!session.is_spawned());
        assert_eq!(session.state(), SessionState::Prepared);
        assert!(
            world
                .store
                .get_session("sess-clock-fail")
                .expect("read row")
                .is_none()
        );
        assert!(world.renewed_events().is_empty());
        assert!(world.read_history().is_empty());
    }

    #[test]
    fn renewal_retains_old_transcript_and_native_files() {
        use std::io::Write as _;

        let world = TestWorld::new();
        let tools = host_tools();
        let id = "sess-transcript";
        let prefix = "pre-existing transcript line\n";
        let native1;
        let bytes1;
        let transcript_path;
        {
            let mut session = world.open(
                id,
                SessionProfile::mind(),
                tools.clone(),
                "prompt one",
                None,
            );
            world.write_scenario(&session, &json!({}));
            session.prompt("start").expect("fresh start");
            let row = world.store.get_session(id).expect("read row").expect("row");
            native1 = world.tessik_home().join(&row.native_session_file);
            bytes1 = fs::read(&native1).expect("native bytes");
            transcript_path = session.prepared().paths().transcript_path.clone();
            stop_session(&mut session);
        }

        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&transcript_path)
            .expect("open transcript");
        file.write_all(prefix.as_bytes())
            .expect("append transcript");
        file.flush().expect("flush transcript");
        let before = fs::read_to_string(&transcript_path).expect("transcript text");
        assert_eq!(before, prefix);

        let mut session = world.open(id, SessionProfile::mind(), tools, "prompt two", None);
        session.prompt("start").expect("renewal");
        let new_id = session.session_id().to_owned();
        assert_ne!(new_id, id);
        let new_row = world
            .store
            .get_session(&new_id)
            .expect("read new row")
            .expect("new row");
        assert_eq!(
            new_row.native_session_file,
            format!("sessions/{id}/omp/native-2.jsonl")
        );
        assert_eq!(fs::read(&native1).expect("old native retained"), bytes1);
        assert_eq!(
            fs::read_to_string(&transcript_path).expect("transcript text"),
            before,
            "transcript content is retained append-only across renewal"
        );
        assert!(
            world
                .tessik_home()
                .join(&new_row.native_session_file)
                .is_file()
        );
        stop_session(&mut session);
    }

    #[test]
    fn fresh_prompt_after_crash_delivers_crash_events_before_new_child_and_resets_steering_dedup() {
        let world = TestWorld::new();
        let tools = host_tools();
        let id = "sess-crash-stale-events";
        let mut session = world.open(id, SessionProfile::mind(), tools, PROMPT, None);
        world.write_scenario(
            &session,
            &json!({
                "onCommand": {
                    "prompt": [
                        emit(json!({
                            "type": "queue_update",
                            "steering": [{"text": "steer"}],
                            "followUp": [],
                            "liveSteered": 1,
                        })),
                        {"op": "crash", "code": 7},
                    ],
                },
            }),
        );
        session
            .prompt("crash turn")
            .expect("first prompt starts and crashes");

        // Deliver the steering snapshot and the exited status, leaving the
        // crash's queued process_exited event and terminal failure unconsumed.
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "steering_updated",
                "content": {"queuedSteering": 1, "queuedFollowUp": 0, "liveSteered": 1},
            })))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "session_status",
                "content": {"state": "exited"},
            })))
        );
        assert_eq!(session.status(), SessionStatusState::Exited);
        assert_eq!(session.state(), SessionState::Prepared);
        assert!(!session.is_spawned());

        world.write_scenario(
            &session,
            &json!({
                "onCommand": {
                    "prompt": [
                        emit(json!({"type": "turn_start"})),
                        emit(json!({
                            "type": "queue_update",
                            "steering": [{"text": "steer"}],
                            "followUp": [],
                            "liveSteered": 1,
                        })),
                        emit(json!({"type": "turn_end"})),
                    ],
                },
            }),
        );
        session
            .prompt("fresh turn")
            .expect("next prompt respawns a fresh child");
        assert!(session.is_spawned());
        assert_eq!(session.status(), SessionStatusState::Idle);

        // The crashed turn's remaining typed event and terminal failure stay
        // observable in order ahead of the fresh child's events.
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "process_exited",
                "content": {"exitCode": 7},
            })))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Err(SessionEventError::Rpc(RpcFailure::ProcessExited {
                code: Some(7),
            }))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            })))
        );
        // Identical steering snapshot from the fresh child proves the dedup
        // state was reset without replaying the crashed child's event.
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "steering_updated",
                "content": {"queuedSteering": 1, "queuedFollowUp": 0, "liveSteered": 1},
            })))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "session_status",
                "content": {"state": "idle"},
            })))
        );
        assert!(matches!(
            session.next_event(EVENT_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));
        stop_session(&mut session);
    }

    #[test]
    fn crashed_turn_failure_is_reported_once_then_next_prompt_respawns_and_resumes_same_native_file()
     {
        let world = TestWorld::new();
        let tools = host_tools();
        let id = "sess-crash-resume";
        let mut session = world.open(id, SessionProfile::mind(), tools, PROMPT, None);
        world.write_scenario(
            &session,
            &json!({
                "onCommand": {
                    "prompt": [
                        emit(json!({"type": "turn_start"})),
                        emit(json!({
                            "type": "message_end",
                            "messageId": "msg-before-crash",
                            "message": {
                                "role": "user",
                                "content": [{"type": "text", "text": "before crash"}],
                            },
                        })),
                        {"op": "crash", "code": 7},
                    ],
                },
            }),
        );
        session
            .prompt("crash turn")
            .expect("first prompt starts and crashes");

        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            })))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "user_message",
                "content": {
                    "messageId": "msg-before-crash",
                    "text": "before crash",
                    "steering": false,
                },
            })))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "session_status",
                "content": {"state": "exited"},
            })))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "process_exited",
                "content": {"exitCode": 7},
            })))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Err(SessionEventError::Rpc(RpcFailure::ProcessExited {
                code: Some(7),
            }))
        );
        assert_eq!(session.status(), SessionStatusState::Exited);
        assert_eq!(session.state(), SessionState::Prepared);
        assert!(!session.is_spawned());

        let row_before = world
            .store
            .get_session(id)
            .expect("read row")
            .expect("open row");
        assert_eq!(row_before.status, SessionRowStatus::Open);
        let native_path = world.tessik_home().join(&row_before.native_session_file);
        assert!(native_path.is_file());

        world.write_scenario(
            &session,
            &json!({
                "onCommand": {
                    "prompt": [
                        emit(json!({"type": "turn_start"})),
                        emit(json!({
                            "type": "message_end",
                            "messageId": "msg-after-respawn",
                            "message": {
                                "role": "user",
                                "content": [{"type": "text", "text": "after respawn"}],
                            },
                        })),
                        emit(json!({"type": "turn_end"})),
                    ],
                },
            }),
        );
        session
            .prompt("respawn turn")
            .expect("next prompt respawns");

        assert!(session.is_spawned());
        assert_eq!(session.state(), SessionState::Started);
        assert_eq!(session.session_id(), id);
        assert_eq!(session.status(), SessionStatusState::Idle);
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            })))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "user_message",
                "content": {
                    "messageId": "msg-after-respawn",
                    "text": "after respawn",
                    "steering": false,
                },
            })))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "session_status",
                "content": {"state": "idle"},
            })))
        );
        let row_after = world.store.get_session(id).expect("read row").expect("row");
        assert_eq!(row_after, row_before);
        assert!(world.renewed_events().is_empty());

        stop_session(&mut session);
        let history = world.read_history();
        assert_eq!(history.len(), 2);
        assert_ne!(history[0]["pid"], history[1]["pid"]);
        assert!(history[0]["flags"]["resume"].is_null());
        assert_eq!(
            history[1]["flags"]["resume"].as_str(),
            Some(native_path.to_string_lossy().as_ref())
        );
    }

    #[test]
    fn crashed_turn_renews_when_native_file_is_corrupt_on_next_prompt() {
        let world = TestWorld::new();
        let tools = host_tools();
        let id = "sess-crash-renew";
        let mut session = world.open(id, SessionProfile::mind(), tools, PROMPT, None);
        world.write_scenario(
            &session,
            &json!({
                "onCommand": {
                    "prompt": [{"op": "crash", "code": 5}],
                },
            }),
        );
        session
            .prompt("crash turn")
            .expect("first prompt starts and crashes");
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "session_status",
                "content": {"state": "exited"},
            })))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "process_exited",
                "content": {"exitCode": 5},
            })))
        );
        assert!(matches!(
            session.next_event(EVENT_TIMEOUT),
            Err(SessionEventError::Rpc(RpcFailure::ProcessExited {
                code: Some(5),
            }))
        ));

        let old_row = world
            .store
            .get_session(id)
            .expect("read row")
            .expect("open row");
        fs::write(
            world.tessik_home().join(&old_row.native_session_file),
            b"{\"type\":\"not-session\",\"id\":\"x\"}\n",
        )
        .expect("corrupt native file");

        world.write_scenario(
            &session,
            &json!({
                "onCommand": {
                    "prompt": [
                        emit(json!({"type": "turn_start"})),
                        emit(json!({"type": "turn_end"})),
                    ],
                },
            }),
        );
        session
            .prompt("after corrupt file")
            .expect("next prompt renews");

        assert!(session.is_spawned());
        assert_eq!(session.state(), SessionState::Started);
        assert_eq!(session.status(), SessionStatusState::Idle);
        assert_ne!(session.session_id(), id);
        let new_id = session.session_id().to_owned();
        let renewed = world.renewed_events();
        assert_eq!(renewed.len(), 1);
        assert_renewed_event(
            &renewed[0],
            id,
            &new_id,
            SessionRenewedReason::FileCorrupt,
            None,
            None,
        );
        let new_row = world
            .store
            .get_session(&new_id)
            .expect("read new row")
            .expect("new row");
        assert_ne!(new_row.native_session_file, old_row.native_session_file);
        assert!(
            world
                .tessik_home()
                .join(&new_row.native_session_file)
                .is_file()
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            })))
        );
        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Ok(expected_event(json!({
                "type": "session_status",
                "content": {"state": "idle"},
            })))
        );
        stop_session(&mut session);
        let history = world.read_history();
        assert_eq!(history.len(), 2);
        assert!(history[0]["flags"]["resume"].is_null());
        assert!(history[1]["flags"]["resume"].is_null());
    }

    #[test]
    fn fresh_spawn_without_session_file_fails_closed_without_row_or_child() {
        let world = TestWorld::new();
        let tools = host_tools();
        let mut session = world.open("sess-omit", SessionProfile::mind(), tools, PROMPT, None);
        world.write_scenario(&session, &json!({"omitSessionFile": true}));
        let error = session
            .prompt("start")
            .expect_err("missing sessionFile must fail closed");
        match error {
            SessionCommandError::Launch(LaunchError::Rpc(RpcFailure::CapabilityMismatch {
                detail: CapabilityMismatchDetail::InvalidSurface { .. },
            })) => {}
            other => panic!("expected typed invalid-surface RPC failure, got {other:?}"),
        }
        assert!(!session.is_spawned());
        assert_eq!(session.state(), SessionState::Prepared);
        assert!(
            world
                .store
                .get_session("sess-omit")
                .expect("read row")
                .is_none()
        );
        assert!(world.renewed_events().is_empty());

        let observation: Value = serde_json::from_slice(
            &fs::read(
                session
                    .prepared()
                    .paths()
                    .home
                    .join("standin-observation.json"),
            )
            .expect("observation file"),
        )
        .expect("observation JSON");
        let pid = u32::try_from(observation["pid"].as_u64().expect("pid")).expect("pid u32");
        assert!(
            !pid_alive(pid),
            "child pid {pid} stayed alive after missing sessionFile disposal"
        );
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
}
