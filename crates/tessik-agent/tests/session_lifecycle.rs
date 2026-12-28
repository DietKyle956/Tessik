//! Real-spawn acceptance tests for TES-70 lifecycle profiles, lazy-spawn
//! coordination, Drone disposal transitions, and bounded parallel Hub shutdown
//! through the scripted `tessik-omp-standin` child.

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
    use tessik_agent::SessionTargetOutcome;
    use tessik_agent::launch::{HostEnvironment, SessionModel, SessionProfile, SessionRequest};
    use tessik_agent::lifecycle::{
        HUB_SHUTDOWN_WINDOW, LifecycleError, LifecycleRegistry, LifecycleState,
    };
    use tessik_agent::omp::{OmpCapabilities, VerifiedOmpBinary};
    use tessik_agent::rpc::limits::{RpcLimits, WRITER_DRAIN_TIMEOUT};
    use tessik_agent::rpc::{DisposeOptions, DisposeTiming};
    use tessik_agent::session::{Session, SessionState};
    use tessik_contract::{Provider, ThinkingLevel};
    use tessik_core::keychain::{Keychain, KeychainError};
    use tessik_core::secret::Secret;
    use tessik_core::{HostToolHandler, HostToolScope, SessionTarget};

    const STANDIN_PATH: &str = env!("CARGO_BIN_EXE_tessik-omp-standin");
    const OMP_VERSION: &str = "18.12.6";
    const SENTINEL_KEY: &str = "sk-lifecycle-sentinel-7a3f9c2e1b";

    struct FakeKeychain {
        entries: BTreeMap<String, Secret>,
    }

    impl FakeKeychain {
        fn new() -> Self {
            let mut entries = BTreeMap::new();
            entries.insert("deepseek".to_string(), Secret::new(SENTINEL_KEY));
            entries.insert(
                "zai".to_string(),
                Secret::new("sk-zai-lifecycle-sentinel-4d2a"),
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

        fn worktree(&self, name: &str) -> PathBuf {
            let path = self.dir.path().join(format!("worktree-{name}"));
            fs::create_dir_all(&path).expect("worktree");
            path
        }

        fn open(
            &self,
            session_id: &str,
            profile: SessionProfile,
            drone_cwd: Option<&Path>,
            drone_id: Option<&str>,
        ) -> Session<'_> {
            let tessik_home = self.tessik_home();
            let request = SessionRequest::new(
                &tessik_home,
                session_id,
                profile,
                test_model(),
                "lifecycle system prompt",
                drone_cwd,
            )
            .with_drone_id(drone_id);
            let scope = if profile.is_mind() {
                HostToolScope::Mind
            } else {
                HostToolScope::Drone {
                    task_id: "task-lifecycle".to_string(),
                    drone_id: drone_id.unwrap_or("drone-lifecycle").to_string(),
                }
            };
            let handler: Arc<dyn HostToolHandler> = Arc::new(NoopHandler { scope });
            Session::open(
                request,
                host_environment(),
                binary(),
                &self.keychain,
                Vec::new(),
                handler,
                self.store.clone(),
                RpcLimits::default(),
            )
            .expect("open session")
        }

        fn observation_path(&self, session: &Session<'_>) -> PathBuf {
            session
                .prepared()
                .paths()
                .home
                .join("standin-observation.json")
        }

        fn write_scenario(&self, session: &Session<'_>, extra: Value) {
            let profile = *session.prepared().profile();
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
            let mut scenario = json!({
                "getState": {
                    "statefulTools": true,
                    "builtinTools": builtin,
                },
            });
            if let Value::Object(extra) = extra {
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

        fn read_observation(&self, path: &Path) -> Value {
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
            "Lifecycle Author",
            "lifecycle@example.test",
            "Lifecycle Committer",
        )
    }

    fn test_model() -> SessionModel {
        SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").expect("model")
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

    fn observation_pid(observation: &Value) -> u32 {
        u32::try_from(observation["pid"].as_u64().expect("observation pid")).expect("pid fits u32")
    }

    #[test]
    fn lifecycle_status_interruption_and_startup_transitions_never_spawn() {
        let world = TestWorld::new();
        let mind = world.open("mind-lifecycle", SessionProfile::mind(), None, None);
        let mind_obs_path = world.observation_path(&mind);
        world.write_scenario(&mind, json!({}));
        let worktree = world.worktree("drone-lifecycle");
        let drone = world.open(
            "drone-lifecycle",
            SessionProfile::drone(),
            Some(&worktree),
            Some("drone-lifecycle"),
        );
        let drone_obs_path = world.observation_path(&drone);
        world.write_scenario(&drone, json!({}));

        let mut registry = LifecycleRegistry::new();
        registry.register_mind("mind", mind).expect("register mind");
        registry
            .register_drone("drone", "task-lifecycle", drone)
            .expect("register drone");
        assert!(!registry.is_spawned("mind"));
        assert!(!registry.is_spawned("drone"));

        registry
            .apply_state("mind", LifecycleState::Running)
            .expect("mind running status");
        registry
            .apply_state("mind", LifecycleState::Idle)
            .expect("mind idle status");
        registry
            .apply_state("drone", LifecycleState::Running)
            .expect("drone running status");
        registry
            .apply_state("drone", LifecycleState::Idle)
            .expect("drone idle status");
        registry
            .apply_state("drone", LifecycleState::Interrupted)
            .expect("drone interruption");
        registry.startup_interrupt();

        assert!(!registry.is_spawned("mind"));
        assert!(!registry.is_spawned("drone"));
        assert!(
            !mind_obs_path.exists(),
            "status and startup transitions must never spawn the Mind child"
        );
        assert!(
            !drone_obs_path.exists(),
            "status, interruption, and startup transitions must never spawn the Drone child"
        );
        assert_eq!(
            registry.session("mind").expect("mind").state(),
            SessionState::Prepared
        );
        assert_eq!(
            registry.session("drone").expect("drone").state(),
            SessionState::Prepared
        );
    }

    #[test]
    fn lifecycle_prompt_and_dispatch_spawn_lazily_on_first_turn_only() {
        let world = TestWorld::new();
        let mind = world.open("mind-lazy", SessionProfile::mind(), None, None);
        let mind_obs_path = world.observation_path(&mind);
        world.write_scenario(&mind, json!({}));
        let worktree = world.worktree("drone-lazy");
        let drone = world.open(
            "drone-lazy",
            SessionProfile::drone(),
            Some(&worktree),
            Some("drone-lazy"),
        );
        let drone_obs_path = world.observation_path(&drone);
        world.write_scenario(&drone, json!({}));

        let mut registry = LifecycleRegistry::new();
        registry.register_mind("mind", mind).expect("register mind");
        registry
            .register_drone("drone", "task-lazy", drone)
            .expect("register drone");

        assert!(!mind_obs_path.exists());
        assert!(!drone_obs_path.exists());
        assert_eq!(
            registry.dispatch("mind", "not a drone"),
            Err(LifecycleError::NotADrone)
        );
        assert!(!mind_obs_path.exists());

        registry.prompt("mind", "hello").expect("mind prompt");
        assert!(registry.is_spawned("mind"));
        let mind_observation = world.read_observation(&mind_obs_path);
        let mind_pid = observation_pid(&mind_observation);
        assert!(pid_alive(mind_pid));
        assert!(!registry.is_spawned("drone"));
        assert!(
            !drone_obs_path.exists(),
            "prompting the Mind must not spawn the Drone child"
        );

        registry
            .dispatch("drone", "start work")
            .expect("drone dispatch");
        assert!(registry.is_spawned("drone"));
        let drone_observation = world.read_observation(&drone_obs_path);
        let drone_pid = observation_pid(&drone_observation);
        assert!(pid_alive(drone_pid));

        registry
            .apply_state("mind", LifecycleState::Idle)
            .expect("mind idle");
        registry
            .apply_state("mind", LifecycleState::Running)
            .expect("mind running");
        registry
            .prompt("mind", "second turn")
            .expect("second prompt");
        let mind_after = world.read_observation(&mind_obs_path);
        assert_eq!(
            observation_pid(&mind_after),
            mind_pid,
            "Mind must keep the same child across idle/status transitions"
        );
        assert!(registry.is_spawned("mind"));

        registry
            .apply_state("drone", LifecycleState::Idle)
            .expect("drone idle");
        assert!(registry.is_spawned("drone"));
        assert!(pid_alive(drone_pid));
        registry
            .dispatch("drone", "continue work")
            .expect("drone dispatch");
        let drone_after = world.read_observation(&drone_obs_path);
        assert_eq!(
            observation_pid(&drone_after),
            drone_pid,
            "Drone idle keeps the same child alive"
        );
    }

    #[test]
    fn drone_interruption_and_terminal_states_dispose_child_while_mind_persists() {
        let world = TestWorld::new();
        let mind = world.open("mind-persist", SessionProfile::mind(), None, None);
        let mind_obs_path = world.observation_path(&mind);
        world.write_scenario(&mind, json!({}));
        let worktree = world.worktree("drone-dispose");
        let drone = world.open(
            "drone-dispose",
            SessionProfile::drone(),
            Some(&worktree),
            Some("drone-dispose"),
        );
        let drone_obs_path = world.observation_path(&drone);
        let drone_history = world.dir.path().join("drone-dispose-history.jsonl");
        world.write_scenario(
            &drone,
            json!({"observationHistoryPath": drone_history.to_string_lossy()}),
        );

        let mut registry = LifecycleRegistry::new();
        registry.register_mind("mind", mind).expect("register mind");
        registry
            .register_drone("drone", "task-dispose", drone)
            .expect("register drone");
        registry.prompt("mind", "stay alive").expect("mind prompt");
        registry
            .dispatch("drone", "start work")
            .expect("drone dispatch");
        let mind_pid = observation_pid(&world.read_observation(&mind_obs_path));
        let first_drone_pid = observation_pid(&world.read_observation(&drone_obs_path));

        registry
            .apply_state("drone", LifecycleState::Idle)
            .expect("drone idle keeps child");
        assert!(registry.is_spawned("drone"));
        assert!(pid_alive(first_drone_pid));
        assert!(
            !drone_history.exists(),
            "idle must not dispose the Drone child"
        );

        let outcome = registry
            .apply_state("drone", LifecycleState::Interrupted)
            .expect("drone interruption disposes child")
            .expect("interruption disposes a live child");
        assert!(
            outcome.exited,
            "Drone child should exit cleanly: {outcome:?}"
        );
        assert!(!outcome.leftover_warning);
        assert!(!registry.is_spawned("drone"));
        assert!(
            wait_for_dead(first_drone_pid, Duration::from_secs(5)),
            "Drone child {first_drone_pid} must be gone after leaving idle"
        );
        assert_eq!(
            fs::read_to_string(&drone_history)
                .expect("disposed Drone child records observation history")
                .lines()
                .count(),
            1,
            "stand-in history must show exactly one completed Drone child"
        );
        assert!(
            registry.is_spawned("mind"),
            "Mind persists across Drone transitions"
        );
        assert!(pid_alive(mind_pid));

        // Interrupted Drones resume by spawning a fresh child only when the
        // next dispatch arrives.
        registry
            .dispatch("drone", "resume work")
            .expect("resume dispatch");
        assert!(registry.is_spawned("drone"));
        let second_drone_pid = observation_pid(&world.read_observation(&drone_obs_path));
        assert_ne!(
            second_drone_pid, first_drone_pid,
            "resuming an interrupted Drone starts a fresh child"
        );
        assert!(pid_alive(second_drone_pid));

        let terminal = registry
            .apply_state("drone", LifecycleState::Terminal)
            .expect("terminal state disposes child")
            .expect("terminal disposes a live child");
        assert!(terminal.exited);
        assert!(!registry.is_spawned("drone"));
        assert!(wait_for_dead(second_drone_pid, Duration::from_secs(5)));
        assert_eq!(
            registry.prompt("drone", "after terminal"),
            Err(LifecycleError::NotAMind)
        );
        assert_eq!(
            registry.dispatch("drone", "after terminal"),
            Err(LifecycleError::SessionEnded)
        );
        assert!(
            !registry.is_spawned("drone"),
            "terminal transitions must never allow another spawn"
        );
        assert_eq!(
            observation_pid(&world.read_observation(&drone_obs_path)),
            second_drone_pid
        );

        registry
            .apply_state("mind", LifecycleState::Idle)
            .expect("mind idle");
        registry
            .apply_state("mind", LifecycleState::Interrupted)
            .expect("mind interruption does not reap");
        assert!(registry.is_spawned("mind"));
        assert!(pid_alive(mind_pid));
    }

    #[test]
    fn terminal_state_disposes_mind_while_non_terminal_states_persist() {
        let world = TestWorld::new();
        let mind = world.open("mind-terminal", SessionProfile::mind(), None, None);
        let obs_path = world.observation_path(&mind);
        world.write_scenario(&mind, json!({}));

        let mut registry = LifecycleRegistry::new();
        registry.register_mind("mind", mind).expect("register mind");
        registry.prompt("mind", "stay alive").expect("mind prompt");
        let mind_pid = observation_pid(&world.read_observation(&obs_path));
        assert!(pid_alive(mind_pid));

        for state in [
            LifecycleState::Running,
            LifecycleState::Idle,
            LifecycleState::Interrupted,
        ] {
            let outcome = registry
                .apply_state("mind", state)
                .expect("mind transition succeeds");
            assert!(
                outcome.is_none(),
                "{state:?} must not dispose the Mind child"
            );
            assert!(registry.is_spawned("mind"));
            assert!(pid_alive(mind_pid));
        }

        let outcome = registry
            .apply_state("mind", LifecycleState::Terminal)
            .expect("Mind terminal transition succeeds")
            .expect("terminal disposes a live Mind child");
        assert!(
            outcome.exited,
            "Mind child should exit cleanly on terminal: {outcome:?}"
        );
        assert!(!outcome.leftover_warning);
        assert!(!registry.is_spawned("mind"));
        assert!(
            wait_for_dead(mind_pid, Duration::from_secs(5)),
            "Mind child {mind_pid} must be gone after terminal"
        );
        assert_eq!(
            registry.prompt("mind", "after terminal"),
            Err(LifecycleError::SessionEnded)
        );
        assert!(!registry.is_spawned("mind"));
    }

    #[test]
    fn drone_registration_rejects_invalid_task_id_with_typed_error() {
        let world = TestWorld::new();
        let mut registry = LifecycleRegistry::new();
        for (index, task_id) in ["", "bad\ntask", "bad\0task"].into_iter().enumerate() {
            let session_id = format!("drone-invalid-task-{index}");
            let worktree = world.worktree(&session_id);
            let drone = world.open(
                &session_id,
                SessionProfile::drone(),
                Some(&worktree),
                Some(&session_id),
            );
            assert_eq!(
                registry.register_drone("drone", task_id, drone),
                Err(LifecycleError::InvalidTaskId),
                "task id {task_id:?} must be a typed InvalidTaskId"
            );
            assert!(!registry.is_spawned("drone"));
        }
    }

    #[test]
    fn task_end_disposes_only_that_tasks_drones() {
        let world = TestWorld::new();
        let mind = world.open("mind-task-end", SessionProfile::mind(), None, None);
        let mind_obs_path = world.observation_path(&mind);
        world.write_scenario(&mind, json!({}));
        let worktree_a = world.worktree("drone-task-a");
        let drone_a = world.open(
            "drone-task-a",
            SessionProfile::drone(),
            Some(&worktree_a),
            Some("drone-task-a"),
        );
        let drone_a_obs_path = world.observation_path(&drone_a);
        world.write_scenario(&drone_a, json!({}));
        let worktree_b = world.worktree("drone-task-b");
        let drone_b = world.open(
            "drone-task-b",
            SessionProfile::drone(),
            Some(&worktree_b),
            Some("drone-task-b"),
        );
        let drone_b_obs_path = world.observation_path(&drone_b);
        world.write_scenario(&drone_b, json!({}));

        let mut registry = LifecycleRegistry::new();
        registry.register_mind("mind", mind).expect("register mind");
        registry
            .register_drone("drone-a", "task-a", drone_a)
            .expect("register drone a");
        registry
            .register_drone("drone-b", "task-b", drone_b)
            .expect("register drone b");
        registry.prompt("mind", "stay").expect("mind prompt");
        registry.dispatch("drone-a", "work a").expect("dispatch a");
        registry.dispatch("drone-b", "work b").expect("dispatch b");
        let mind_pid = observation_pid(&world.read_observation(&mind_obs_path));
        let pid_a = observation_pid(&world.read_observation(&drone_a_obs_path));
        let pid_b = observation_pid(&world.read_observation(&drone_b_obs_path));

        let outcomes = registry.end_task("task-a");
        assert_eq!(outcomes.len(), 1);
        assert!(
            outcomes
                .get("drone-a")
                .is_some_and(|outcome| outcome.exited)
        );
        assert!(!registry.is_spawned("drone-a"));
        assert!(wait_for_dead(pid_a, Duration::from_secs(5)));
        assert_eq!(
            registry.dispatch("drone-a", "after task end"),
            Err(LifecycleError::SessionEnded)
        );

        assert!(
            registry.is_spawned("drone-b"),
            "another Task's Drone child stays alive"
        );
        assert!(pid_alive(pid_b));
        assert!(registry.is_spawned("mind"));
        assert!(pid_alive(mind_pid));

        let shutdown = registry.shutdown();
        assert_eq!(shutdown.children, 2);
        assert_eq!(shutdown.exited, 2);
        assert!(shutdown.leftover_warnings.is_empty());
        assert!(!registry.is_spawned("mind"));
        assert!(!registry.is_spawned("drone-b"));
        assert!(wait_for_dead(mind_pid, Duration::from_secs(5)));
        assert!(wait_for_dead(pid_b, Duration::from_secs(5)));
    }

    #[test]
    fn hub_shutdown_disposes_all_children_in_parallel_within_one_bounded_window() {
        assert_eq!(HUB_SHUTDOWN_WINDOW, Duration::from_secs(8));
        let default_timing = DisposeTiming::default();
        let writer_drain = WRITER_DRAIN_TIMEOUT.min(default_timing.graceful_wait);
        let post_kill_join = WRITER_DRAIN_TIMEOUT.min(default_timing.kill_wait);
        assert_eq!(
            default_timing.graceful_wait + default_timing.kill_wait + writer_drain + post_kill_join,
            HUB_SHUTDOWN_WINDOW
        );

        let world = TestWorld::new();
        let mind = world.open("mind-shutdown", SessionProfile::mind(), None, None);
        let mind_obs_path = world.observation_path(&mind);
        world.write_scenario(&mind, json!({"ignoreStdinClose": true}));
        let worktree_1 = world.worktree("drone-shutdown-1");
        let drone_1 = world.open(
            "drone-shutdown-1",
            SessionProfile::drone(),
            Some(&worktree_1),
            Some("drone-shutdown-1"),
        );
        let drone_1_obs = world.observation_path(&drone_1);
        world.write_scenario(&drone_1, json!({"ignoreStdinClose": true}));
        let worktree_2 = world.worktree("drone-shutdown-2");
        let drone_2 = world.open(
            "drone-shutdown-2",
            SessionProfile::drone(),
            Some(&worktree_2),
            Some("drone-shutdown-2"),
        );
        let drone_2_obs = world.observation_path(&drone_2);
        world.write_scenario(&drone_2, json!({"ignoreStdinClose": true}));
        let worktree_3 = world.worktree("drone-shutdown-3");
        let drone_3 = world.open(
            "drone-shutdown-3",
            SessionProfile::drone(),
            Some(&worktree_3),
            Some("drone-shutdown-3"),
        );
        let drone_3_obs = world.observation_path(&drone_3);
        world.write_scenario(&drone_3, json!({"ignoreStdinClose": true}));

        let mut registry = LifecycleRegistry::new();
        registry.register_mind("mind", mind).expect("register mind");
        registry
            .register_drone("drone-1", "task-shutdown-1", drone_1)
            .expect("register drone 1");
        registry
            .register_drone("drone-2", "task-shutdown-2", drone_2)
            .expect("register drone 2");
        registry
            .register_drone("drone-3", "task-shutdown-3", drone_3)
            .expect("register drone 3");
        registry.prompt("mind", "stay").expect("mind prompt");
        registry.dispatch("drone-1", "work 1").expect("dispatch 1");
        registry.dispatch("drone-2", "work 2").expect("dispatch 2");
        registry.dispatch("drone-3", "work 3").expect("dispatch 3");

        let pids = vec![
            observation_pid(&world.read_observation(&mind_obs_path)),
            observation_pid(&world.read_observation(&drone_1_obs)),
            observation_pid(&world.read_observation(&drone_2_obs)),
            observation_pid(&world.read_observation(&drone_3_obs)),
        ];
        for pid in &pids {
            assert!(
                pid_alive(*pid),
                "child {pid} should be alive before shutdown"
            );
        }

        let timing = DisposeTiming {
            graceful_wait: Duration::from_millis(250),
            kill_wait: Duration::from_millis(250),
        };
        let started = Instant::now();
        let report = registry.shutdown_with_options(DisposeOptions {
            send_abort: true,
            timing,
        });
        let elapsed = started.elapsed();

        assert_eq!(report.children, 4);
        assert_eq!(report.exited, 4, "all children must exit: {report:?}");
        assert!(
            report.leftover_warnings.is_empty(),
            "clean forced kill must not report leftovers: {report:?}"
        );
        assert!(
            elapsed >= timing.graceful_wait,
            "shutdown returned before honoring the graceful window: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_millis(800),
            "4 children each waiting {:?} must be disposed in parallel, not sequentially: {elapsed:?}",
            timing.graceful_wait
        );
        for pid in &pids {
            assert!(
                wait_for_dead(*pid, Duration::from_secs(5)),
                "child {pid} survived Hub shutdown"
            );
        }
        assert!(!registry.is_spawned("mind"), "mind still holds a child");
        assert_eq!(
            registry.prompt("mind", "after shutdown"),
            Err(LifecycleError::SessionEnded),
            "mind must refuse new spawns after shutdown"
        );
        for key in ["drone-1", "drone-2", "drone-3"] {
            assert!(!registry.is_spawned(key), "{key} still holds a child");
            assert_eq!(
                registry.dispatch(key, "after shutdown"),
                Err(LifecycleError::SessionEnded),
                "{key} must refuse new spawns after shutdown"
            );
        }
    }

    #[test]
    fn hub_shutdown_aggregates_payload_free_leftover_warnings() {
        let world = TestWorld::new();
        let mut registry = LifecycleRegistry::new();
        let mut observation_paths = Vec::new();

        let mind = world.open("mind-leftover", SessionProfile::mind(), None, None);
        let mind_obs = world.observation_path(&mind);
        world.write_scenario(&mind, json!({"ignoreStdinClose": true}));
        registry.register_mind("mind", mind).expect("register mind");
        observation_paths.push(mind_obs);

        let drone_keys = ["drone-leftover-0", "drone-leftover-1", "drone-leftover-2"];
        for (index, key) in drone_keys.iter().enumerate() {
            let worktree = world.worktree(key);
            let drone = world.open(key, SessionProfile::drone(), Some(&worktree), Some(key));
            let obs = world.observation_path(&drone);
            world.write_scenario(&drone, json!({"ignoreStdinClose": true}));
            registry
                .register_drone(*key, format!("task-leftover-{index}"), drone)
                .expect("register drone");
            observation_paths.push(obs);
        }

        registry.prompt("mind", "stay").expect("mind prompt");
        for key in drone_keys {
            registry.dispatch(key, "work").expect("dispatch drone");
        }
        let pids: Vec<u32> = observation_paths
            .iter()
            .map(|path| observation_pid(&world.read_observation(path)))
            .collect();

        let report = registry.shutdown_with_options(DisposeOptions {
            send_abort: true,
            timing: DisposeTiming {
                graceful_wait: Duration::from_millis(120),
                kill_wait: Duration::ZERO,
            },
        });

        assert_eq!(report.children, 4);
        assert!(
            !report.leftover_warnings.is_empty(),
            "a zero kill wait on parked children must report leftover warnings: {report:?}"
        );
        assert!(report.leftover_warnings.len() <= report.children);
        let mut warned_keys: Vec<&str> = report
            .leftover_warnings
            .iter()
            .map(|warning| warning.session_key.as_str())
            .collect();
        warned_keys.sort_unstable();
        let warning_count = warned_keys.len();
        warned_keys.dedup();
        assert_eq!(
            warned_keys.len(),
            warning_count,
            "each child reports at most one leftover warning"
        );
        let all_keys = [
            "mind",
            "drone-leftover-0",
            "drone-leftover-1",
            "drone-leftover-2",
        ];
        for key in &warned_keys {
            assert!(
                all_keys.contains(key),
                "unexpected leftover warning key {key}"
            );
        }
        let rendered = format!("{report:?}");
        assert!(
            !rendered.contains(SENTINEL_KEY),
            "leftover report must be payload-free: {rendered}"
        );
        for warning in &report.leftover_warnings {
            let text = warning.to_string();
            assert!(!text.contains(SENTINEL_KEY));
            assert!(
                !text.contains("lifecycle system prompt"),
                "warning must not carry prompt payload: {text}"
            );
        }
        for pid in pids {
            assert!(
                wait_for_dead(pid, Duration::from_secs(5)),
                "child {pid} must be reaped after shutdown drops its connection"
            );
        }
    }

    #[test]
    fn profile_appropriate_lazy_spawn_paths_reject_wrong_profile_without_spawning() {
        let world = TestWorld::new();
        let mind = world.open("mind-wrong-path", SessionProfile::mind(), None, None);
        let mind_obs_path = world.observation_path(&mind);
        world.write_scenario(&mind, json!({}));
        let worktree = world.worktree("drone-wrong-path");
        let drone = world.open(
            "drone-wrong-path",
            SessionProfile::drone(),
            Some(&worktree),
            Some("drone-wrong-path"),
        );
        let drone_obs_path = world.observation_path(&drone);
        world.write_scenario(&drone, json!({}));

        let mut registry = LifecycleRegistry::new();
        registry.register_mind("mind", mind).expect("register mind");
        registry
            .register_drone("drone", "task-wrong-path", drone)
            .expect("register drone");

        assert_eq!(
            registry.prompt("drone", "drones cannot use prompt"),
            Err(LifecycleError::NotAMind)
        );
        assert_eq!(
            registry.dispatch("mind", "minds cannot use dispatch"),
            Err(LifecycleError::NotADrone)
        );
        assert!(!registry.is_spawned("mind"));
        assert!(!registry.is_spawned("drone"));
        assert!(!mind_obs_path.exists());
        assert!(!drone_obs_path.exists());

        registry.prompt("mind", "mind path").expect("mind prompt");
        registry
            .dispatch("drone", "drone path")
            .expect("drone dispatch");
        assert!(registry.is_spawned("mind"));
        assert!(registry.is_spawned("drone"));
    }

    #[test]
    fn registry_applies_role_target_and_preserves_unknown_and_ended_errors() {
        let world = TestWorld::new();
        let mind = world.open("mind-role-target", SessionProfile::mind(), None, None);
        let obs_path = world.observation_path(&mind);
        world.write_scenario(&mind, json!({}));
        let mut registry = LifecycleRegistry::new();
        registry.register_mind("mind", mind).expect("register mind");

        let initial = SessionTarget {
            provider: Provider::Deepseek,
            model_id: "deepseek-v4-flash".to_string(),
            thinking_level: ThinkingLevel::High,
        };
        assert_eq!(
            registry.apply_role_target("unknown", &initial),
            Err(LifecycleError::UnknownSession)
        );
        assert_eq!(
            registry.apply_role_target("mind", &initial),
            Ok(SessionTargetOutcome::Unchanged)
        );

        let updated = SessionTarget {
            provider: Provider::Deepseek,
            model_id: "deepseek-v4-pro".to_string(),
            thinking_level: ThinkingLevel::Low,
        };
        assert_eq!(
            registry.apply_role_target("mind", &updated),
            Ok(SessionTargetOutcome::Applied)
        );
        let session = registry.session("mind").expect("mind session");
        assert_eq!(session.model().model_id, "deepseek-v4-pro");
        assert_eq!(session.model().thinking_level, ThinkingLevel::Low);
        assert!(!registry.is_spawned("mind"));
        assert!(
            !obs_path.exists(),
            "unstarted role target application must not spawn"
        );

        registry
            .apply_state("mind", LifecycleState::Terminal)
            .expect("terminal transition");
        assert_eq!(
            registry.apply_role_target("mind", &updated),
            Err(LifecycleError::SessionEnded)
        );
    }

    #[test]
    fn post_terminal_lifecycle_transitions_fail_closed() {
        let world = TestWorld::new();
        let mind = world.open("mind-ended", SessionProfile::mind(), None, None);
        let mind_obs_path = world.observation_path(&mind);
        world.write_scenario(&mind, json!({}));
        let worktree = world.worktree("drone-ended");
        let drone = world.open(
            "drone-ended",
            SessionProfile::drone(),
            Some(&worktree),
            Some("drone-ended"),
        );
        let drone_obs_path = world.observation_path(&drone);
        world.write_scenario(&drone, json!({}));

        let mut registry = LifecycleRegistry::new();
        registry.register_mind("mind", mind).expect("register mind");
        registry
            .register_drone("drone", "task-ended", drone)
            .expect("register drone");
        registry.prompt("mind", "spawn mind").expect("mind prompt");
        registry
            .dispatch("drone", "spawn drone")
            .expect("drone dispatch");
        let mind_pid = observation_pid(&world.read_observation(&mind_obs_path));
        let drone_pid = observation_pid(&world.read_observation(&drone_obs_path));

        registry
            .apply_state("mind", LifecycleState::Terminal)
            .expect("mind terminal transition");
        registry
            .apply_state("drone", LifecycleState::Terminal)
            .expect("drone terminal transition");
        assert!(!registry.is_spawned("mind"));
        assert!(!registry.is_spawned("drone"));
        assert!(wait_for_dead(mind_pid, Duration::from_secs(5)));
        assert!(wait_for_dead(drone_pid, Duration::from_secs(5)));

        for state in [
            LifecycleState::Running,
            LifecycleState::Idle,
            LifecycleState::Interrupted,
            LifecycleState::Terminal,
        ] {
            assert_eq!(
                registry.apply_state("mind", state),
                Err(LifecycleError::SessionEnded),
                "post-terminal mind {state:?} must fail closed"
            );
            assert_eq!(
                registry.apply_state("drone", state),
                Err(LifecycleError::SessionEnded),
                "post-terminal drone {state:?} must fail closed"
            );
        }
        assert_eq!(
            registry.prompt("mind", "after terminal"),
            Err(LifecycleError::SessionEnded)
        );
        assert_eq!(
            registry.dispatch("drone", "after terminal"),
            Err(LifecycleError::SessionEnded)
        );
        assert!(!registry.is_spawned("mind"));
        assert!(!registry.is_spawned("drone"));
        assert_eq!(
            observation_pid(&world.read_observation(&mind_obs_path)),
            mind_pid,
            "post-terminal transitions must not spawn a new Mind child"
        );
        assert_eq!(
            observation_pid(&world.read_observation(&drone_obs_path)),
            drone_pid,
            "post-terminal transitions must not spawn a new Drone child"
        );
    }
}
