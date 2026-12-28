//! End-to-end Session normalized event stream tests through the real
//! `tessik-omp-standin` child over pipes. Raw OMP frames never leave the
//! adapter; every test observes only normalized `SessionEvent` values and the
//! app-owned transcript.

mod common;

#[cfg(unix)]
mod unix {
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use crate::common::{
        CONTRACT_EVENT_TYPES, NoopHandler, RAW_ONLY_FRAME_TYPES, install_trace_capture,
        wait_for_captured_log_contains,
    };
    use serde_json::{Value, json};
    use tessik_agent::SessionEventError;
    use tessik_agent::SessionTargetOutcome;
    use tessik_agent::launch::{HostEnvironment, SessionModel, SessionProfile, SessionRequest};
    use tessik_agent::normalize::{ToolAuditEntry, ToolAuditPhase, UsageFact};
    use tessik_agent::omp::{OmpCapabilities, VerifiedOmpBinary};
    use tessik_agent::rpc::error::RpcFailure;
    use tessik_agent::rpc::limits::RpcLimits;
    use tessik_agent::session::UsageRecorder;
    use tessik_agent::session::{Session, SessionCommandError, SessionState};
    use tessik_contract::{
        Provider, SESSION_ARGUMENTS_JSON_MAX_BYTES, SESSION_ERROR_MESSAGE_MAX_BYTES,
        SESSION_RESULT_JSON_MAX_BYTES, SessionEvent, SessionStatusState, SessionUsage,
        ThinkingLevel,
    };
    use tessik_core::keychain::{Keychain, KeychainError};
    use tessik_core::secret::Secret;
    use tessik_core::{HostToolScope, SessionTarget};

    const STANDIN_PATH: &str = env!("CARGO_BIN_EXE_tessik-omp-standin");
    const OMP_VERSION: &str = "18.12.6";
    const SENTINEL_KEY: &str = "sk-session-event-stream-sentinel-7a3f9c2e";
    const EVENT_TIMEOUT: Duration = Duration::from_secs(5);
    const QUIET_TIMEOUT: Duration = Duration::from_millis(100);

    struct FakeKeychain {
        entries: BTreeMap<String, Secret>,
    }

    impl FakeKeychain {
        fn new() -> Self {
            let mut entries = BTreeMap::new();
            entries.insert("deepseek".to_string(), Secret::new(SENTINEL_KEY));
            entries.insert(
                "zai".to_string(),
                Secret::new("sk-zai-event-stream-sentinel"),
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

        fn open(&self, profile: SessionProfile) -> Session<'_> {
            self.open_named("event-stream", profile)
        }

        fn open_named(&self, session_id: &str, profile: SessionProfile) -> Session<'_> {
            let tessik_home = self.tessik_home();
            let worktree = self.dir.path().join("worktree");
            if !profile.is_mind() {
                fs::create_dir_all(&worktree).expect("worktree");
            }
            let request = SessionRequest::new(
                &tessik_home,
                session_id,
                profile,
                SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").expect("model"),
                "system prompt",
                (!profile.is_mind()).then_some(worktree.as_path()),
            );
            Session::open(
                request,
                HostEnvironment::new("Event Author", "event@example.test", "Event Committer"),
                VerifiedOmpBinary {
                    path: PathBuf::from(STANDIN_PATH),
                    version: OMP_VERSION.to_string(),
                    capabilities: OmpCapabilities {
                        native_mid_turn_steering: true,
                    },
                },
                &self.keychain,
                Vec::new(),
                Arc::new(NoopHandler {
                    scope: HostToolScope::Mind,
                }),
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

    fn scenario_with_steps(steps: Value) -> Value {
        let mut scenario = base_scenario();
        scenario["steps"] = steps;
        scenario
    }

    fn scenario_with_prompt_steps(steps: Value) -> Value {
        let mut scenario = base_scenario();
        scenario["onCommand"] = json!({"prompt": steps});
        scenario
    }

    fn scenario_with_prompt_sequence(batches: Value) -> Value {
        let mut scenario = base_scenario();
        scenario["onCommandSequence"] = json!({"prompt": batches});
        scenario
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

    fn emit(frame: Value) -> Value {
        json!({"op": "emit", "frame": frame})
    }

    fn expected(value: Value) -> SessionEvent {
        serde_json::from_value(value).expect("expected contract event literal")
    }

    fn expected_usage(value: Value) -> SessionUsage {
        serde_json::from_value(value).expect("expected usage literal")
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
            !RAW_ONLY_FRAME_TYPES.contains(&event_type),
            "raw frame type leaked into event: {event_type}"
        );
        let text = value.to_string();
        assert!(!text.contains("assistantMessageEvent"));
        assert!(!text.contains("sessionSettled"));
        assert!(!text.contains("partialResult"));
    }

    fn next_checked(session: &mut Session<'_>) -> SessionEvent {
        let event = session.next_event(EVENT_TIMEOUT).expect("next event");
        assert_clean_event(&event);
        event
    }

    fn transcript_events(path: &Path) -> Vec<SessionEvent> {
        let contents = fs::read_to_string(path).expect("read transcript");
        contents
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str::<SessionEvent>(line).expect("transcript line event"))
            .collect()
    }

    fn assert_no_raw_frames_in_transcript(path: &Path) {
        let contents = fs::read_to_string(path).expect("read transcript");
        assert!(!contents.contains("\"assistantMessageEvent\""));
        assert!(!contents.contains("\"sessionSettled\""));
        for raw in RAW_ONLY_FRAME_TYPES {
            assert!(
                !contents.contains(&format!("\"type\":\"{raw}\"")),
                "raw frame `{raw}` leaked into transcript"
            );
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).expect("metadata").permissions().mode() & 0o777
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
            panic!("failed to read observation {}: {error}", path.display())
        });
        serde_json::from_slice(&bytes).expect("observation JSON")
    }

    fn observation_pid(observation: &Value) -> u32 {
        u32::try_from(observation["pid"].as_u64().expect("observation pid")).expect("pid u32")
    }

    fn pid_alive(pid: u32) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    fn recorder_pair() -> (Arc<Mutex<Vec<UsageFact>>>, Box<dyn UsageRecorder>) {
        struct CapturingRecorder {
            facts: Arc<Mutex<Vec<UsageFact>>>,
        }
        impl UsageRecorder for CapturingRecorder {
            fn record_usage(
                &mut self,
                usage: UsageFact,
            ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
                self.facts.lock().expect("lock facts").push(usage);
                Ok(())
            }
        }
        let facts = Arc::new(Mutex::new(Vec::new()));
        let recorder = Box::new(CapturingRecorder {
            facts: Arc::clone(&facts),
        });
        (facts, recorder)
    }

    #[test]
    fn persisted_user_message_is_normalized_and_appended_to_transcript() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        let session_root = session.prepared().paths().session_root.clone();
        fs::write(&transcript, "pre-existing\n").expect("seed transcript");
        write_scenario(
            &session,
            &scenario_with_steps(json!([emit(json!({
                "type": "message_end",
                "messageId": "msg-user-1",
                "message": {
                    "role": "user",
                    "content": [{"type": "text", "text": "Summarize status."}],
                },
            })),])),
        );
        session.prompt("start").expect("started");

        let event = next_checked(&mut session);
        assert_eq!(
            event,
            expected(json!({
                "type": "user_message",
                "content": {
                    "messageId": "msg-user-1",
                    "text": "Summarize status.",
                    "steering": false,
                },
            }))
        );

        let contents = fs::read_to_string(&transcript).expect("transcript");
        let expected_line = format!(
            "{}\n",
            serde_json::to_string(&event).expect("serialize event")
        );
        assert_eq!(contents, format!("pre-existing\n{expected_line}"));
        assert_eq!(mode(&session_root), 0o700);
        assert_eq!(mode(&transcript), 0o600);
        assert_no_raw_frames_in_transcript(&transcript);
    }

    #[test]
    fn turn_failed_uses_persisted_user_message_id_and_retains_failed_turn_content() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-user-persisted",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "Summarize status."}],
                    },
                })),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-assistant-before-failure",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "Working on the summary."}],
                        "provider": "deepseek",
                        "model": "deepseek-v4-flash",
                        "stopReason": "stop",
                    },
                })),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-wire-failed",
                    "status": "error",
                    "error": {
                        "stopReason": "error",
                        "errorStatus": 429,
                        "errorId": 64,
                        "retryable": true,
                        "errorMessage": "rate limited",
                    },
                })),
            ])),
        );
        session.prompt("start").expect("started");

        let user = expected(json!({
            "type": "user_message",
            "content": {
                "messageId": "msg-user-persisted",
                "text": "Summarize status.",
                "steering": false,
            },
        }));
        let assistant = expected(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-before-failure",
                "blocks": [{"type": "text", "content": {"text": "Working on the summary."}}],
                "stopReason": "stop",
            },
        }));
        let turn_failed = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-user-persisted",
                "stopReason": "error",
                "errorStatus": 429,
                "errorId": 64,
                "retryable": true,
                "errorMessage": "rate limited",
            },
        }));

        assert_eq!(next_checked(&mut session), user);
        assert_eq!(next_checked(&mut session), assistant);
        assert_eq!(next_checked(&mut session), turn_failed);
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));
        assert_eq!(
            transcript_events(&transcript),
            vec![user, assistant, turn_failed]
        );
        let transcript_text = fs::read_to_string(&transcript).expect("transcript");
        assert!(
            !transcript_text.contains("msg-wire-failed"),
            "raw prompt_result messageId leaked into transcript"
        );
        assert_no_raw_frames_in_transcript(&transcript);
    }

    #[test]
    fn turn_failed_message_id_is_absent_without_persisted_user_message() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        write_scenario(
            &session,
            &scenario_with_steps(json!([emit(json!({
                "type": "prompt_result",
                "messageId": "msg-wire-failed",
                "status": "error",
                "error": {
                    "stopReason": "error",
                    "errorStatus": 401,
                    "messageId": "msg-wire-error",
                    "errorMessage": "unauthorized",
                },
            })),])),
        );
        session.prompt("start").expect("started");

        let turn_failed = expected(json!({
            "type": "turn_failed",
            "content": {
                "stopReason": "error",
                "errorStatus": 401,
                "errorMessage": "unauthorized",
            },
        }));
        assert_eq!(next_checked(&mut session), turn_failed);
        let value = serde_json::to_value(&turn_failed).expect("serialize");
        assert!(value["content"].get("messageId").is_none());
        assert_eq!(transcript_events(&transcript), vec![turn_failed]);
        let transcript_text = fs::read_to_string(&transcript).expect("transcript");
        assert!(!transcript_text.contains("msg-wire-failed"));
        assert!(!transcript_text.contains("msg-wire-error"));
    }

    #[test]
    fn turn_failed_message_id_tracks_last_of_multiple_persisted_user_messages() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-user-1",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "first message"}],
                    },
                })),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-user-2",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "second message"}],
                    },
                })),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-wire-failed",
                    "status": "error",
                    "error": {"stopReason": "error", "errorMessage": "failed"},
                })),
            ])),
        );
        session.prompt("start").expect("started");

        let first = expected(json!({
            "type": "user_message",
            "content": {"messageId": "msg-user-1", "text": "first message", "steering": false},
        }));
        let second = expected(json!({
            "type": "user_message",
            "content": {"messageId": "msg-user-2", "text": "second message", "steering": false},
        }));
        let turn_failed = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-user-2",
                "stopReason": "error",
                "errorMessage": "failed",
            },
        }));

        assert_eq!(next_checked(&mut session), first);
        assert_eq!(next_checked(&mut session), second);
        assert_eq!(next_checked(&mut session), turn_failed);
        assert_eq!(
            transcript_events(&transcript),
            vec![first, second, turn_failed]
        );
    }

    #[test]
    fn turn_failed_message_id_tracks_last_persisted_steering_user_message() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-user-start",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "start turn"}],
                    },
                })),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-user-steer",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "steer mid-turn"}],
                        "steering": true,
                    },
                })),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-wire-failed",
                    "status": "error",
                    "error": {"stopReason": "error", "errorMessage": "failed"},
                })),
            ])),
        );
        session.prompt("start").expect("started");

        let start = expected(json!({
            "type": "user_message",
            "content": {"messageId": "msg-user-start", "text": "start turn", "steering": false},
        }));
        let steer = expected(json!({
            "type": "user_message",
            "content": {"messageId": "msg-user-steer", "text": "steer mid-turn", "steering": true},
        }));
        let turn_failed = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-user-steer",
                "stopReason": "error",
                "errorMessage": "failed",
            },
        }));

        assert_eq!(next_checked(&mut session), start);
        assert_eq!(next_checked(&mut session), steer);
        assert_eq!(next_checked(&mut session), turn_failed);
        assert_eq!(
            transcript_events(&transcript),
            vec![start, steer, turn_failed]
        );
    }

    #[test]
    fn turn_failed_message_id_resets_on_child_respawn() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        write_scenario(
            &session,
            &scenario_with_prompt_steps(json!([
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-before-respawn",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "before respawn"}],
                    },
                })),
                {"op": "crash", "code": 7},
            ])),
        );
        session.prompt("first").expect("first prompt");

        let user_before_respawn = expected(json!({
            "type": "user_message",
            "content": {
                "messageId": "msg-before-respawn",
                "text": "before respawn",
                "steering": false,
            },
        }));
        assert_eq!(next_checked(&mut session), user_before_respawn);
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "exited"},
            }))
        );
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

        write_scenario(
            &session,
            &scenario_with_prompt_steps(json!([emit(json!({
                "type": "prompt_result",
                "messageId": "msg-wire-after-respawn",
                "status": "error",
                "error": {
                    "stopReason": "error",
                    "errorMessage": "after respawn failure",
                },
            })),])),
        );
        session.prompt("second").expect("respawn prompt");

        let turn_failed = expected(json!({
            "type": "turn_failed",
            "content": {
                "stopReason": "error",
                "errorMessage": "after respawn failure",
            },
        }));
        assert_eq!(next_checked(&mut session), turn_failed);
        let value = serde_json::to_value(&turn_failed).expect("serialize");
        assert!(
            value["content"].get("messageId").is_none(),
            "respawned child must not inherit the previous child's user message id"
        );
        assert_eq!(
            transcript_events(&transcript),
            vec![user_before_respawn, turn_failed]
        );
        let transcript_text = fs::read_to_string(&transcript).expect("transcript");
        assert!(!transcript_text.contains("msg-wire-after-respawn"));
    }

    #[test]
    fn turn_failed_message_id_resets_on_provider_respawn() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        write_scenario(
            &session,
            &scenario_with_prompt_steps(json!([
                emit(json!({"type": "turn_start"})),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-before-provider-respawn",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "before provider respawn"}],
                    },
                })),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-wire-first",
                    "status": "error",
                    "error": {"stopReason": "error", "errorMessage": "first failure"},
                    "sessionSettled": true,
                })),
            ])),
        );
        session.prompt("first").expect("first prompt");

        let user = expected(json!({
            "type": "user_message",
            "content": {
                "messageId": "msg-before-provider-respawn",
                "text": "before provider respawn",
                "steering": false,
            },
        }));
        let first_failure = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-before-provider-respawn",
                "stopReason": "error",
                "errorMessage": "first failure",
            },
        }));
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            }))
        );
        assert_eq!(next_checked(&mut session), user);
        assert_eq!(next_checked(&mut session), first_failure);
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "idle"},
            }))
        );

        write_scenario(
            &session,
            &scenario_with_prompt_steps(json!([emit(json!({
                "type": "prompt_result",
                "messageId": "msg-wire-after-provider-respawn",
                "status": "error",
                "error": {"stopReason": "error", "errorMessage": "second failure"},
            })),])),
        );
        let target = SessionTarget {
            provider: Provider::Zai,
            model_id: "glm-5.3-flashx".to_string(),
            thinking_level: ThinkingLevel::Medium,
        };
        assert_eq!(
            session.apply_role_target(&target),
            Ok(SessionTargetOutcome::Respawned)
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
        session.prompt("second").expect("respawned prompt");

        let second_failure = expected(json!({
            "type": "turn_failed",
            "content": {
                "stopReason": "error",
                "errorMessage": "second failure",
            },
        }));
        assert_eq!(next_checked(&mut session), second_failure);
        let persisted = transcript_events(&transcript);
        let failed_message_ids: Vec<Option<&str>> = persisted
            .iter()
            .filter_map(|event| match event {
                SessionEvent::TurnFailed(payload) => Some(payload.message_id.as_deref()),
                _ => None,
            })
            .collect();
        assert_eq!(
            failed_message_ids,
            vec![Some("msg-before-provider-respawn"), None],
            "provider respawn must clear the previous child's tracked user message id"
        );
    }

    #[test]
    fn turn_failed_message_id_clears_at_clean_turn_boundary() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(json!({"type": "turn_start"})),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-turn-1",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "completed turn"}],
                    },
                })),
                emit(json!({"type": "turn_end"})),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-wire-next-turn",
                    "status": "error",
                    "error": {"stopReason": "error", "errorMessage": "next turn failed"},
                })),
            ])),
        );
        session.prompt("start").expect("started");

        let user = expected(json!({
            "type": "user_message",
            "content": {
                "messageId": "msg-turn-1",
                "text": "completed turn",
                "steering": false,
            },
        }));
        let turn_failed = expected(json!({
            "type": "turn_failed",
            "content": {
                "stopReason": "error",
                "errorMessage": "next turn failed",
            },
        }));

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            }))
        );
        assert_eq!(next_checked(&mut session), user);
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "idle"},
            }))
        );
        assert_eq!(next_checked(&mut session), turn_failed);
        let value = serde_json::to_value(&turn_failed).expect("serialize");
        assert!(
            value["content"].get("messageId").is_none(),
            "a cleanly ended turn must clear the tracked user message id"
        );
        assert_eq!(transcript_events(&transcript), vec![user, turn_failed]);
    }

    #[test]
    fn turn_failed_message_id_is_preserved_for_retries_without_duplicating_user_message() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(json!({"type": "turn_start"})),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-retained",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "retain this turn"}],
                    },
                })),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-wire-first",
                    "status": "error",
                    "error": {"stopReason": "error", "errorMessage": "first failure"},
                    "sessionSettled": true,
                })),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-wire-retry",
                    "status": "error",
                    "error": {"stopReason": "error", "errorMessage": "retry failure"},
                })),
            ])),
        );
        session.prompt("start").expect("started");

        let user = expected(json!({
            "type": "user_message",
            "content": {
                "messageId": "msg-retained",
                "text": "retain this turn",
                "steering": false,
            },
        }));
        let first_failure = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-retained",
                "stopReason": "error",
                "errorMessage": "first failure",
            },
        }));
        let retry_failure = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-retained",
                "stopReason": "error",
                "errorMessage": "retry failure",
            },
        }));

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            }))
        );
        assert_eq!(next_checked(&mut session), user);
        assert_eq!(next_checked(&mut session), first_failure);
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "idle"},
            }))
        );
        assert_eq!(next_checked(&mut session), retry_failure);

        let persisted = transcript_events(&transcript);
        assert_eq!(
            persisted,
            vec![user, first_failure, retry_failure],
            "the retried turn must not duplicate the user message"
        );
        let user_count = persisted
            .iter()
            .filter(|event| matches!(event, SessionEvent::UserMessage(_)))
            .count();
        assert_eq!(user_count, 1);
    }

    #[test]
    fn retry_last_turn_without_retained_failed_turn_refuses_without_rpc() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        let transcript_before = fs::read_to_string(&transcript).expect("read transcript before");

        assert_eq!(
            session.retry_last_turn(),
            Err(SessionCommandError::NoFailedTurnToRetry)
        );
        assert!(!session.is_spawned());
        assert_eq!(session.state(), SessionState::Prepared);
        assert_eq!(
            fs::read_to_string(&transcript).expect("read transcript after"),
            transcript_before
        );
        assert!(transcript_events(&transcript).is_empty());
        assert!(
            !observation_path(&session).exists(),
            "retry refusal must not spawn the child or send a prompt"
        );
    }

    #[test]
    fn retry_last_turn_resends_retained_text_without_duplicating_user_message() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        let retained_text = "retry this transient failure";
        write_scenario(
            &session,
            &scenario_with_prompt_sequence(json!([
                [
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
                        "messageId": "msg-wire-first",
                        "status": "error",
                        "error": {
                            "stopReason": "error",
                            "errorStatus": 503,
                            "errorId": 131072,
                            "retryable": true,
                            "errorMessage": "transient failure",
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
            ])),
        );
        session
            .prompt(retained_text)
            .expect("first prompt accepted");

        let user = expected(json!({
            "type": "user_message",
            "content": {
                "messageId": "msg-original",
                "text": retained_text,
                "steering": false,
            },
        }));
        let first_failure = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-original",
                "stopReason": "error",
                "errorStatus": 503,
                "errorId": 131072,
                "retryable": true,
                "errorMessage": "transient failure",
            },
        }));
        let busy = expected(json!({
            "type": "session_status",
            "content": {"state": "busy"},
        }));
        let idle = expected(json!({
            "type": "session_status",
            "content": {"state": "idle"},
        }));
        let recovered = expected(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-recovered",
                "blocks": [{"type": "text", "content": {"text": "Recovered."}}],
                "stopReason": "stop",
            },
        }));

        assert_eq!(next_checked(&mut session), busy);
        assert_eq!(next_checked(&mut session), user);
        assert_eq!(next_checked(&mut session), first_failure);
        assert_eq!(next_checked(&mut session), idle);

        session.retry_last_turn().expect("explicit retry accepted");

        assert_eq!(next_checked(&mut session), busy);
        assert_eq!(next_checked(&mut session), recovered);
        assert_eq!(next_checked(&mut session), idle);
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));

        assert_eq!(
            transcript_events(&transcript),
            vec![user, first_failure, recovered],
            "explicit retry must not duplicate the persisted user_message"
        );
        let observation = read_observation(&observation_path(&session));
        let prompts: Vec<&Value> = observation["lifecycle"]["controlCommands"]
            .as_array()
            .expect("controlCommands array")
            .iter()
            .filter(|command| command["type"] == "prompt")
            .collect();
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0]["message"], retained_text);
        assert_eq!(prompts[1]["message"], retained_text);
    }

    #[test]
    fn retry_failure_keeps_original_message_id_and_waits_for_explicit_retry() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        let retained_text = "retry this failed turn";
        write_scenario(
            &session,
            &scenario_with_prompt_sequence(json!([
                [
                    emit(json!({"type": "turn_start"})),
                    emit(json!({
                        "type": "message_end",
                        "messageId": "msg-original-failure",
                        "message": {
                            "role": "user",
                            "content": [{"type": "text", "text": retained_text}],
                        },
                    })),
                    emit(json!({
                        "type": "prompt_result",
                        "messageId": "msg-wire-first",
                        "status": "error",
                        "error": {
                            "stopReason": "error",
                            "errorStatus": 503,
                            "errorId": 131072,
                            "retryable": true,
                            "errorMessage": "transient failure",
                        },
                        "sessionSettled": true,
                    })),
                ],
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
                        "messageId": "msg-wire-retry",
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
                        "messageId": "msg-assistant-third",
                        "message": {
                            "role": "assistant",
                            "content": [{"type": "text", "text": "Recovered on third attempt."}],
                            "provider": "deepseek",
                            "model": "deepseek-v4-flash",
                            "stopReason": "stop",
                        },
                    })),
                    emit(json!({
                        "type": "prompt_result",
                        "messageId": "msg-wire-third",
                        "status": "success",
                        "sessionSettled": true,
                    })),
                ],
            ])),
        );
        session
            .prompt(retained_text)
            .expect("first prompt accepted");

        let user = expected(json!({
            "type": "user_message",
            "content": {
                "messageId": "msg-original-failure",
                "text": retained_text,
                "steering": false,
            },
        }));
        let first_failure = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-original-failure",
                "stopReason": "error",
                "errorStatus": 503,
                "errorId": 131072,
                "retryable": true,
                "errorMessage": "transient failure",
            },
        }));
        let retry_failure = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-original-failure",
                "stopReason": "error",
                "errorStatus": 400,
                "errorId": 8388608,
                "retryable": false,
                "errorMessage": "context overflow",
            },
        }));
        let busy = expected(json!({
            "type": "session_status",
            "content": {"state": "busy"},
        }));
        let idle = expected(json!({
            "type": "session_status",
            "content": {"state": "idle"},
        }));
        let recovered = expected(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-third",
                "blocks": [{"type": "text", "content": {"text": "Recovered on third attempt."}}],
                "stopReason": "stop",
            },
        }));

        assert_eq!(next_checked(&mut session), busy);
        assert_eq!(next_checked(&mut session), user);
        assert_eq!(next_checked(&mut session), first_failure);
        assert_eq!(next_checked(&mut session), idle);

        session
            .retry_last_turn()
            .expect("first explicit retry accepted");

        assert_eq!(next_checked(&mut session), busy);
        assert_eq!(next_checked(&mut session), retry_failure);
        assert_eq!(next_checked(&mut session), idle);
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));

        assert_eq!(
            transcript_events(&transcript),
            vec![user.clone(), first_failure.clone(), retry_failure.clone()],
            "retry failure must keep one user_message and attribute both failures to it"
        );
        let prompt_messages = |session: &Session<'_>| -> Vec<Value> {
            let observation = read_observation(&observation_path(session));
            observation["lifecycle"]["controlCommands"]
                .as_array()
                .expect("controlCommands array")
                .iter()
                .filter(|command| command["type"] == "prompt")
                .map(|command| command["message"].clone())
                .collect()
        };
        assert_eq!(
            prompt_messages(&session),
            vec![json!(retained_text), json!(retained_text)],
            "the agent must not automatically send a third attempt"
        );

        session
            .retry_last_turn()
            .expect("retained failed turn remains available for another explicit retry");
        assert_eq!(next_checked(&mut session), busy);
        assert_eq!(next_checked(&mut session), recovered);
        assert_eq!(next_checked(&mut session), idle);
        assert_eq!(
            prompt_messages(&session),
            vec![
                json!(retained_text),
                json!(retained_text),
                json!(retained_text),
            ]
        );
        assert_eq!(
            transcript_events(&transcript),
            vec![user, first_failure, retry_failure, recovered],
            "explicit retries must never duplicate the persisted user_message"
        );
    }

    #[test]
    fn retry_without_user_message_frame_does_not_suppress_a_later_turn() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        let retained_text = "first retryable request";
        write_scenario(
            &session,
            &scenario_with_prompt_sequence(json!([
                [
                    emit(json!({"type": "turn_start"})),
                    emit(json!({
                        "type": "message_end",
                        "messageId": "msg-first",
                        "message": {
                            "role": "user",
                            "content": [{"type": "text", "text": retained_text}],
                        },
                    })),
                    emit(json!({
                        "type": "prompt_result",
                        "messageId": "msg-wire-first",
                        "status": "error",
                        "error": {
                            "stopReason": "error",
                            "errorId": 131072,
                            "retryable": true,
                            "errorMessage": "transient failure",
                        },
                        "sessionSettled": true,
                    })),
                ],
                [
                    emit(json!({"type": "turn_start"})),
                    emit(json!({
                        "type": "message_end",
                        "messageId": "msg-assistant-retry",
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
                [
                    emit(json!({"type": "turn_start"})),
                    emit(json!({
                        "type": "message_end",
                        "messageId": "msg-next-turn",
                        "message": {
                            "role": "user",
                            "content": [{"type": "text", "text": "next unrelated turn"}],
                        },
                    })),
                    emit(json!({
                        "type": "prompt_result",
                        "messageId": "msg-wire-next",
                        "status": "success",
                        "sessionSettled": true,
                    })),
                ],
            ])),
        );
        session
            .prompt(retained_text)
            .expect("first prompt accepted");

        let user = expected(json!({
            "type": "user_message",
            "content": {
                "messageId": "msg-first",
                "text": retained_text,
                "steering": false,
            },
        }));
        let first_failure = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-first",
                "stopReason": "error",
                "errorId": 131072,
                "retryable": true,
                "errorMessage": "transient failure",
            },
        }));
        let busy = expected(json!({
            "type": "session_status",
            "content": {"state": "busy"},
        }));
        let idle = expected(json!({
            "type": "session_status",
            "content": {"state": "idle"},
        }));
        let retry_assistant = expected(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-retry",
                "blocks": [{"type": "text", "content": {"text": "Recovered."}}],
                "stopReason": "stop",
            },
        }));
        let next_user = expected(json!({
            "type": "user_message",
            "content": {
                "messageId": "msg-next-turn",
                "text": "next unrelated turn",
                "steering": false,
            },
        }));

        assert_eq!(next_checked(&mut session), busy);
        assert_eq!(next_checked(&mut session), user.clone());
        assert_eq!(next_checked(&mut session), first_failure.clone());
        assert_eq!(next_checked(&mut session), idle.clone());

        session.retry_last_turn().expect("explicit retry accepted");
        assert_eq!(next_checked(&mut session), busy.clone());
        assert_eq!(next_checked(&mut session), retry_assistant.clone());
        assert_eq!(next_checked(&mut session), idle.clone());

        session
            .prompt("next unrelated turn")
            .expect("later unrelated prompt accepted");
        assert_eq!(next_checked(&mut session), busy);
        assert_eq!(next_checked(&mut session), next_user.clone());
        assert_eq!(next_checked(&mut session), idle);

        assert_eq!(
            transcript_events(&transcript),
            vec![user, first_failure, retry_assistant, next_user],
            "a retry response with no user_message frame must not swallow a later turn's user message"
        );
    }

    #[test]
    fn persisted_event_variants_stream_in_order_and_write_transcript() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        let session_root = session.prepared().paths().session_root.clone();

        let usage_json = json!({
            "inputTokens": 1200,
            "outputTokens": 340,
            "cacheReadTokens": 100,
            "cacheWriteTokens": 50,
            "totalTokens": 1690,
            "reasoningTokens": 80,
            "contextTokens": 2048,
            "costInputUsd": 0.0012,
            "costOutputUsd": 0.0034,
            "costCacheReadUsd": 0.0001,
            "costCacheWriteUsd": 0.0002,
            "costTotalUsd": 0.0049,
        });
        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-user-1",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "Summarize the failing test."}],
                    },
                })),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-assistant-1",
                    "message": {
                        "role": "assistant",
                        "content": [
                            {"type": "thinking", "thinking": "First check the fixture bytes."},
                            {"type": "tool_use", "id": "ignored-block"},
                            {"type": "text", "text": "I reviewed the failing test."},
                        ],
                        "provider": "deepseek",
                        "model": "deepseek-v4-flash",
                        "usage": {
                            "input": 1200,
                            "output": 340,
                            "cacheRead": 100,
                            "cacheWrite": 50,
                            "totalTokens": 1690,
                            "reasoningTokens": 80,
                            "contextTokens": 2048,
                            "cost": {
                                "input": 0.0012,
                                "output": 0.0034,
                                "cacheRead": 0.0001,
                                "cacheWrite": 0.0002,
                                "total": 0.0049,
                            },
                        },
                        "stopReason": "stop",
                    },
                })),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-assistant-2",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "No usage reported."}],
                        "provider": "zai",
                        "model": "glm-5",
                        "stopReason": "stop",
                    },
                })),
                emit(json!({
                    "type": "tool_execution_start",
                    "toolCallId": "tool-call-1",
                    "toolName": "bash",
                    "args": {"command": "cargo test", "timeout": 30},
                })),
                emit(json!({
                    "type": "tool_execution_end",
                    "toolCallId": "tool-call-1",
                    "toolName": "bash",
                    "result": {"exitCode": 0, "stdout": "ok"},
                    "isError": false,
                })),
                emit(json!({
                    "type": "prompt_result",
                    "messageId": "msg-failed-1",
                    "status": "error",
                    "error": {
                        "stopReason": "max_tokens",
                        "errorStatus": 429,
                        "errorId": 700,
                        "retryable": true,
                        "errorMessage": "rate limited",
                    },
                    "sessionSettled": true,
                })),
                emit(json!({
                    "type": "auto_compaction_start",
                    "reason": "threshold",
                    "action": "snapcompact",
                })),
                emit(json!({
                    "type": "auto_compaction_end",
                    "action": "snapcompact",
                    "result": {"tokensBefore": 1000, "tokensAfter": 400},
                })),
                emit(json!({
                    "type": "model_changed",
                    "provider": "zai",
                    "modelId": "glm-5",
                })),
                emit(json!({
                    "type": "notice",
                    "level": "warning",
                    "message": "heads up",
                })),
            ])),
        );
        session.prompt("start").expect("started");

        let user = expected(json!({
            "type": "user_message",
            "content": {
                "messageId": "msg-user-1",
                "text": "Summarize the failing test.",
                "steering": false,
            },
        }));
        let assistant_with_usage = expected(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-1",
                "blocks": [
                    {"type": "thinking", "content": {"thinking": "First check the fixture bytes."}},
                    {"type": "text", "content": {"text": "I reviewed the failing test."}},
                ],
                "stopReason": "stop",
                "usage": usage_json,
            },
        }));
        let assistant_without_usage = expected(json!({
            "type": "assistant_message",
            "content": {
                "messageId": "msg-assistant-2",
                "blocks": [
                    {"type": "text", "content": {"text": "No usage reported."}},
                ],
                "stopReason": "stop",
            },
        }));
        let tool_started = expected(json!({
            "type": "tool_call_started",
            "content": {
                "toolCallId": "tool-call-1",
                "toolName": "bash",
                "argumentsJson": "{\"command\":\"cargo test\",\"timeout\":30}",
                "origin": "built_in",
            },
        }));
        let tool_finished = expected(json!({
            "type": "tool_call_finished",
            "content": {
                "toolCallId": "tool-call-1",
                "toolName": "bash",
                "isError": false,
                "resultJson": "{\"exitCode\":0,\"stdout\":\"ok\"}",
                "truncated": false,
            },
        }));
        let turn_failed = expected(json!({
            "type": "turn_failed",
            "content": {
                "messageId": "msg-user-1",
                "stopReason": "max_tokens",
                "errorStatus": 429,
                "errorId": 700,
                "retryable": true,
                "errorMessage": "rate limited",
            },
        }));
        let compacting = expected(json!({
            "type": "session_status",
            "content": {"state": "compacting"},
        }));
        let compacted = expected(json!({
            "type": "context_compacted",
            "content": {
                "reason": "threshold",
                "action": "snapcompact",
                "tokensBefore": 1000,
                "tokensAfter": 400,
            },
        }));
        let idle = expected(json!({
            "type": "session_status",
            "content": {"state": "idle"},
        }));
        let model_changed = expected(json!({
            "type": "model_changed",
            "content": {"provider": "zai", "modelId": "glm-5"},
        }));
        let notice = expected(json!({
            "type": "notice",
            "content": {"level": "warning", "message": "heads up"},
        }));

        let mut returned = Vec::new();
        for expected_event in [
            &user,
            &assistant_with_usage,
            &assistant_without_usage,
            &tool_started,
            &tool_finished,
            &turn_failed,
            &compacting,
            &compacted,
            &idle,
            &model_changed,
            &notice,
        ] {
            let event = next_checked(&mut session);
            assert_eq!(&event, expected_event);
            returned.push(event);
        }
        let quiet = session
            .next_event(QUIET_TIMEOUT)
            .expect_err("no further events after scripted stream");
        assert!(matches!(quiet, SessionEventError::Timeout { .. }));

        let persisted = vec![
            user,
            assistant_with_usage,
            assistant_without_usage,
            tool_started,
            tool_finished,
            turn_failed,
            compacted,
            model_changed,
            notice,
        ];
        assert_eq!(transcript_events(&transcript), persisted);
        assert_eq!(mode(&session_root), 0o700);
        assert_eq!(mode(&transcript), 0o600);
        assert_no_raw_frames_in_transcript(&transcript);
        assert_eq!(returned.len(), 11);
    }

    #[test]
    fn live_only_events_status_and_mid_turn_snapshot_follow_normalizer_state() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();

        assert_eq!(session.status(), SessionStatusState::Idle);
        assert_eq!(
            session.snapshot_event(),
            expected(json!({
                "type": "session_snapshot",
                "content": {"state": "idle", "pendingTools": []},
            }))
        );

        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(json!({"type": "turn_start"})),
                emit(json!({
                    "type": "message_start",
                    "messageId": "msg-live-1",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "Working on the task."}],
                    },
                })),
                emit(json!({
                    "type": "tool_execution_start",
                    "toolCallId": "tool-live-1",
                    "toolName": "bash",
                    "args": {"command": "sleep 1"},
                })),
                emit(json!({
                    "type": "tool_execution_update",
                    "toolCallId": "tool-live-1",
                    "toolName": "bash",
                    "partialResult": "RAW-UPDATE-NEVER-LEAK",
                    "args": {"command": "raw-arg-never-leak"},
                    "result": {"secret": "raw-result-never-leak"},
                })),
                emit(json!({
                    "type": "message_update",
                    "messageId": "msg-live-1",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "thinking", "thinking": "Check "}],
                    },
                    "assistantMessageEvent": {
                        "type": "thinking_delta",
                        "contentIndex": 0,
                        "delta": "Check ",
                    },
                })),
                emit(json!({
                    "type": "message_update",
                    "messageId": "msg-live-1",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "Done "}],
                    },
                    "assistantMessageEvent": {
                        "type": "text_delta",
                        "contentIndex": 0,
                        "delta": "Done ",
                    },
                })),
                emit(json!({
                    "type": "queue_update",
                    "steering": [{"text": "steer-body-never-leak"}],
                    "followUp": [{"text": "first-body"}, {"text": "second-body"}],
                    "liveSteered": 1,
                })),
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
                emit(json!({"type": "turn_end"})),
            ])),
        );
        session.prompt("start").expect("started");

        let busy = expected(json!({
            "type": "session_status",
            "content": {"state": "busy"},
        }));
        let event = next_checked(&mut session);
        assert_eq!(event, busy);
        assert_eq!(session.status(), SessionStatusState::Busy);
        assert_eq!(
            session.snapshot_event(),
            expected(json!({
                "type": "session_snapshot",
                "content": {"state": "busy", "pendingTools": []},
            }))
        );

        let tool_started = expected(json!({
            "type": "tool_call_started",
            "content": {
                "toolCallId": "tool-live-1",
                "toolName": "bash",
                "argumentsJson": "{\"command\":\"sleep 1\"}",
                "origin": "built_in",
            },
        }));
        let event = next_checked(&mut session);
        assert_eq!(event, tool_started);
        let snapshot = session.snapshot_event();
        assert!(matches!(snapshot, SessionEvent::SessionSnapshot(_)));
        assert_eq!(
            snapshot,
            expected(json!({
                "type": "session_snapshot",
                "content": {
                    "state": "busy",
                    "activeMessage": {
                        "messageId": "msg-live-1",
                        "blocks": [
                            {"type": "text", "content": {"text": "Working on the task."}},
                        ],
                    },
                    "pendingTools": [{"toolCallId": "tool-live-1", "toolName": "bash"}],
                },
            }))
        );

        let thinking_delta = expected(json!({
            "type": "thinking_delta",
            "content": {"messageId": "msg-live-1", "delta": "Check "},
        }));
        assert_eq!(next_checked(&mut session), thinking_delta);
        assert_eq!(
            session.snapshot_event(),
            expected(json!({
                "type": "session_snapshot",
                "content": {
                    "state": "busy",
                    "activeMessage": {
                        "messageId": "msg-live-1",
                        "blocks": [
                            {"type": "thinking", "content": {"thinking": "Check "}},
                        ],
                    },
                    "pendingTools": [{"toolCallId": "tool-live-1", "toolName": "bash"}],
                },
            }))
        );

        let assistant_delta = expected(json!({
            "type": "assistant_delta",
            "content": {"messageId": "msg-live-1", "delta": "Done "},
        }));
        assert_eq!(next_checked(&mut session), assistant_delta);
        assert_eq!(
            session.snapshot_event(),
            expected(json!({
                "type": "session_snapshot",
                "content": {
                    "state": "busy",
                    "activeMessage": {
                        "messageId": "msg-live-1",
                        "blocks": [{"type": "text", "content": {"text": "Done "}}],
                    },
                    "pendingTools": [{"toolCallId": "tool-live-1", "toolName": "bash"}],
                },
            }))
        );

        let steering = expected(json!({
            "type": "steering_updated",
            "content": {
                "queuedSteering": 1,
                "queuedFollowUp": 2,
                "liveSteered": 1,
            },
        }));
        let steering_event = next_checked(&mut session);
        assert_eq!(steering_event, steering);
        let steering_json = serde_json::to_string(&steering_event).expect("serialize steering");
        assert!(!steering_json.contains("steer-body-never-leak"));
        assert!(!steering_json.contains("first-body"));
        assert!(!steering_json.contains("second-body"));

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "compacting"},
            }))
        );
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
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            }))
        );
        assert_eq!(session.status(), SessionStatusState::Busy);

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "idle"},
            }))
        );
        assert_eq!(session.status(), SessionStatusState::Idle);
        assert_eq!(
            session.snapshot_event(),
            expected(json!({
                "type": "session_snapshot",
                "content": {"state": "idle", "pendingTools": []},
            }))
        );

        let persisted = transcript_events(&transcript);
        assert_eq!(persisted.len(), 2);
        assert_eq!(
            persisted[0],
            expected(json!({
                "type": "tool_call_started",
                "content": {
                    "toolCallId": "tool-live-1",
                    "toolName": "bash",
                    "argumentsJson": "{\"command\":\"sleep 1\"}",
                    "origin": "built_in",
                },
            }))
        );
        assert_eq!(
            persisted[1],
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
        let transcript_text = fs::read_to_string(&transcript).expect("transcript");
        assert!(!transcript_text.contains("RAW-UPDATE-NEVER-LEAK"));
        assert!(!transcript_text.contains("raw-arg-never-leak"));
        assert!(!transcript_text.contains("steer-body-never-leak"));
        assert_no_raw_frames_in_transcript(&transcript);
    }

    #[test]
    fn tool_payload_caps_replace_over_limit_json_with_typed_markers() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(json!({
                    "type": "tool_execution_start",
                    "toolCallId": "tool-args-at-cap",
                    "toolName": "edit",
                    "args": {"path": "a".repeat(SESSION_ARGUMENTS_JSON_MAX_BYTES - 11)},
                })),
                emit(json!({
                    "type": "tool_execution_start",
                    "toolCallId": "tool-args-over-cap",
                    "toolName": "edit",
                    "args": {"path": "a".repeat(SESSION_ARGUMENTS_JSON_MAX_BYTES - 10)},
                })),
                emit(json!({
                    "type": "tool_execution_end",
                    "toolCallId": "tool-result-at-cap",
                    "toolName": "bash",
                    "result": {"path": "r".repeat(SESSION_RESULT_JSON_MAX_BYTES - 11)},
                    "isError": false,
                })),
                emit(json!({
                    "type": "tool_execution_end",
                    "toolCallId": "tool-result-over-cap",
                    "toolName": "bash",
                    "result": {"path": "r".repeat(SESSION_RESULT_JSON_MAX_BYTES - 10)},
                    "isError": false,
                })),
            ])),
        );
        session.prompt("start").expect("started");

        let args_at_cap = format!(
            "{{\"path\":\"{}\"}}",
            "a".repeat(SESSION_ARGUMENTS_JSON_MAX_BYTES - 11)
        );
        assert_eq!(args_at_cap.len(), 262_144);
        let started_at = next_checked(&mut session);
        assert_eq!(
            started_at,
            expected(json!({
                "type": "tool_call_started",
                "content": {
                    "toolCallId": "tool-args-at-cap",
                    "toolName": "edit",
                    "argumentsJson": args_at_cap,
                    "origin": "built_in",
                },
            }))
        );
        let started_at_json = serde_json::to_value(&started_at).expect("serialize");
        assert!(started_at_json["content"].get("truncated").is_none());

        let started_over = next_checked(&mut session);
        assert_eq!(
            started_over,
            expected(json!({
                "type": "tool_call_started",
                "content": {
                    "toolCallId": "tool-args-over-cap",
                    "toolName": "edit",
                    "argumentsJson":
                        "{\"limitBytes\":262144,\"originalBytes\":262145,\"truncated\":true}",
                    "origin": "built_in",
                },
            }))
        );
        let started_over_json = serde_json::to_value(&started_over).expect("serialize");
        assert!(started_over_json["content"].get("truncated").is_none());

        let result_at_cap = format!(
            "{{\"path\":\"{}\"}}",
            "r".repeat(SESSION_RESULT_JSON_MAX_BYTES - 11)
        );
        assert_eq!(result_at_cap.len(), 262_144);
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "tool_call_finished",
                "content": {
                    "toolCallId": "tool-result-at-cap",
                    "toolName": "bash",
                    "isError": false,
                    "resultJson": result_at_cap,
                    "truncated": false,
                },
            }))
        );

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "tool_call_finished",
                "content": {
                    "toolCallId": "tool-result-over-cap",
                    "toolName": "bash",
                    "isError": false,
                    "resultJson":
                        "{\"limitBytes\":262144,\"originalBytes\":262145,\"truncated\":true}",
                    "truncated": true,
                },
            }))
        );
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));
    }

    #[test]
    fn stderr_and_logs_redact_secrets_and_never_emit_payloads_or_errors() {
        install_trace_capture();
        const PROMPT_SENTINEL: &str = "PROMPT_SENTINEL_e4a7";
        const TOOL_ARGS_SENTINEL: &str = "TOOL_ARGS_SENTINEL_b91c";
        const TOOL_RESULT_SENTINEL: &str = "TOOL_RESULT_SENTINEL_72d0";
        const TRANSCRIPT_SENTINEL: &str = "TRANSCRIPT_SENTINEL_a553";
        const RAW_FRAME_SENTINEL: &str = "RAW_FRAME_SENTINEL_8c1e";
        const BEARER: &str = "session-bearer-token-6f20";
        const API_KEY: &str = "session-api-key-value-3b9d";
        const STDERR_MARKER: &str = "SESSION_STDERR_LOGGED_LINE_51af";

        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::drone());
        let mut scenario = scenario_with_prompt_steps(json!([
            {
                "op": "emitStderr",
                "line": format!(
                    "provider key {SENTINEL_KEY} Authorization: Bearer {BEARER} x-api-key: {API_KEY}"
                ),
            },
            {"op": "emitStderr", "line": STDERR_MARKER},
            emit(json!({
                "type": "tool_execution_start",
                "toolCallId": "tool-payload",
                "toolName": "bash",
                "args": {"command": TOOL_ARGS_SENTINEL},
            })),
            emit(json!({
                "type": "tool_execution_end",
                "toolCallId": "tool-payload",
                "toolName": "bash",
                "result": {"stdout": TOOL_RESULT_SENTINEL},
                "isError": false,
            })),
            emit(json!({
                "type": "message_end",
                "messageId": "msg-transcript-sentinel",
                "message": {
                    "role": "user",
                    "content": [{"type": "text", "text": TRANSCRIPT_SENTINEL}],
                },
            })),
            emit(json!({
                "type": "future_additive_event",
                "payload": {"raw": RAW_FRAME_SENTINEL},
            })),
            {"op": "crash", "code": 9},
        ]));
        scenario["getState"]["builtinTools"] = json!([
            {"name": "read"},
            {"name": "bash"},
            {"name": "edit"},
            {"name": "write"},
        ]);
        write_scenario(&session, &scenario);
        session.prompt(PROMPT_SENTINEL).expect("started");

        let mut normalized_events = 0usize;
        let error_text = loop {
            match session.next_event(EVENT_TIMEOUT) {
                Ok(_) => normalized_events += 1,
                Err(SessionEventError::Rpc(failure)) => {
                    break format!("{failure} {failure:?}");
                }
                Err(other) => panic!("unexpected event error: {other:?}"),
            }
        };
        assert!(normalized_events > 0, "expected normalized events to flow");

        let captured = wait_for_captured_log_contains(Duration::from_secs(2), STDERR_MARKER);

        assert!(
            captured.contains("[redacted]"),
            "expected redaction marker in captured trace: {captured}"
        );
        let forbidden = [
            PROMPT_SENTINEL,
            TOOL_ARGS_SENTINEL,
            TOOL_RESULT_SENTINEL,
            TRANSCRIPT_SENTINEL,
            RAW_FRAME_SENTINEL,
            SENTINEL_KEY,
            BEARER,
            API_KEY,
        ];
        for sentinel in forbidden {
            assert!(
                !captured.contains(sentinel),
                "sensitive value `{sentinel}` leaked into trace logs: {captured}"
            );
            assert!(
                !error_text.contains(sentinel),
                "sensitive value `{sentinel}` leaked into error envelope: {error_text}"
            );
        }
        assert!(
            !error_text.contains(STDERR_MARKER),
            "OMP stderr leaked into error envelope: {error_text}"
        );
    }

    #[test]
    fn prompt_error_message_redacts_and_caps_at_4096_bytes() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let at_cap = "e".repeat(SESSION_ERROR_MESSAGE_MAX_BYTES);
        let over_cap = "e".repeat(SESSION_ERROR_MESSAGE_MAX_BYTES + 1);
        let utf8_raw = format!("a{}", "é".repeat(3_000));
        let sensitive = format!(
            "Bearer bearer-token-1 sk-live-secret-2 api-key=raw-api-value {} {}",
            SENTINEL_KEY,
            "x".repeat(5_000)
        );
        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(json!({
                    "type": "prompt_result",
                    "status": "error",
                    "error": {"stopReason": "error", "errorMessage": at_cap},
                })),
                emit(json!({
                    "type": "prompt_result",
                    "status": "error",
                    "error": {"stopReason": "error", "errorMessage": over_cap},
                })),
                emit(json!({
                    "type": "prompt_result",
                    "status": "error",
                    "error": {"stopReason": "error", "errorMessage": utf8_raw},
                })),
                emit(json!({
                    "type": "prompt_result",
                    "status": "error",
                    "error": {"stopReason": "error", "errorMessage": sensitive},
                })),
                emit(json!({
                    "type": "prompt_result",
                    "status": "error",
                    "error": {"stopReason": "error"},
                })),
            ])),
        );
        session.prompt("start").expect("started");

        let event = next_checked(&mut session);
        assert_eq!(
            event,
            expected(json!({
                "type": "turn_failed",
                "content": {
                    "stopReason": "error",
                    "errorMessage": "e".repeat(4_096),
                },
            }))
        );

        let event = next_checked(&mut session);
        assert_eq!(
            event,
            expected(json!({
                "type": "turn_failed",
                "content": {
                    "stopReason": "error",
                    "errorMessage": "e".repeat(4_096),
                },
            }))
        );
        let value = serde_json::to_value(&event).expect("serialize");
        let message = value["content"]["errorMessage"]
            .as_str()
            .expect("error message");
        assert_eq!(message.len(), 4_096);

        let event = next_checked(&mut session);
        let value = serde_json::to_value(&event).expect("serialize");
        let message = value["content"]["errorMessage"]
            .as_str()
            .expect("error message");
        let expected_utf8 = format!("a{}", "é".repeat(2_047));
        assert_eq!(message, expected_utf8);
        assert_eq!(message.len(), 4_095);
        assert!(message.len() <= SESSION_ERROR_MESSAGE_MAX_BYTES);
        assert!(message.is_char_boundary(message.len()));

        let event = next_checked(&mut session);
        let prefix = "Bearer [redacted] [redacted] api-key=[redacted] [redacted] ";
        let expected_redacted = format!(
            "{prefix}{}",
            "x".repeat(SESSION_ERROR_MESSAGE_MAX_BYTES - prefix.len())
        );
        assert_eq!(
            event,
            expected(json!({
                "type": "turn_failed",
                "content": {
                    "stopReason": "error",
                    "errorMessage": expected_redacted,
                },
            }))
        );
        let value = serde_json::to_value(&event).expect("serialize");
        let message = value["content"]["errorMessage"]
            .as_str()
            .expect("error message");
        assert_eq!(message.len(), 4_096);
        assert!(!message.contains("bearer-token-1"));
        assert!(!message.contains("sk-live-secret-2"));
        assert!(!message.contains("raw-api-value"));
        assert!(!message.contains(SENTINEL_KEY));

        let event = next_checked(&mut session);
        assert_eq!(
            event,
            expected(json!({
                "type": "turn_failed",
                "content": {"stopReason": "error"},
            }))
        );
        let value = serde_json::to_value(&event).expect("serialize");
        assert!(value["content"].get("errorMessage").is_none());
    }

    #[test]
    fn builtin_tool_audit_tracks_start_update_end_and_skips_missing_payloads() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::drone());
        let transcript = session.prepared().paths().transcript_path.clone();
        let mut scenario = scenario_with_steps(json!([
            emit(json!({
                "type": "tool_execution_start",
                "toolCallId": "tool-bash",
                "toolName": "bash",
                "args": {"command": "cargo test --locked", "timeout": 30},
            })),
            emit(json!({
                "type": "tool_execution_end",
                "toolCallId": "tool-bash",
                "toolName": "bash",
                "result": {"stdout": "ok", "exitCode": 0},
                "isError": false,
            })),
            emit(json!({
                "type": "tool_execution_start",
                "toolCallId": "tool-edit",
                "toolName": "edit",
                "args": {"path": "src/lib.rs", "oldText": "before", "newText": "after"},
            })),
            emit(json!({
                "type": "tool_execution_update",
                "toolCallId": "tool-edit",
                "toolName": "edit",
                "partialResult": "RAW-TOOL-UPDATE-NEVER-LEAK",
                "args": {"command": "raw-tool-args-never-leak"},
                "unknownRawField": "RAW-UNKNOWN-FIELD-NEVER-LEAK",
            })),
            emit(json!({
                "type": "tool_execution_end",
                "toolCallId": "tool-edit",
                "toolName": "edit",
                "result": {"path": "src/lib.rs", "changed": true},
                "isError": false,
            })),
            emit(json!({
                "type": "tool_execution_start",
                "toolCallId": "tool-ls",
                "toolName": "ls",
            })),
            emit(json!({
                "type": "tool_execution_end",
                "toolCallId": "tool-ls",
                "toolName": "ls",
                "isError": true,
            })),
            emit(json!({
                "type": "tool_execution_update",
                "toolCallId": "tool-live",
                "toolName": "bash",
                "result": {"secret": "RAW-TOOL-RESULT-NEVER-LEAK"},
                "isError": true,
            })),
        ]));
        scenario["getState"]["builtinTools"] = json!([
            {"name": "read"},
            {"name": "bash"},
            {"name": "edit"},
            {"name": "write"},
        ]);
        write_scenario(&session, &scenario);
        session.prompt("start").expect("started");

        let events = vec![
            expected(json!({
                "type": "tool_call_started",
                "content": {
                    "toolCallId": "tool-bash",
                    "toolName": "bash",
                    "argumentsJson": "{\"command\":\"cargo test --locked\",\"timeout\":30}",
                    "origin": "built_in",
                },
            })),
            expected(json!({
                "type": "tool_call_finished",
                "content": {
                    "toolCallId": "tool-bash",
                    "toolName": "bash",
                    "isError": false,
                    "resultJson": "{\"exitCode\":0,\"stdout\":\"ok\"}",
                    "truncated": false,
                },
            })),
            expected(json!({
                "type": "tool_call_started",
                "content": {
                    "toolCallId": "tool-edit",
                    "toolName": "edit",
                    "argumentsJson":
                        "{\"newText\":\"after\",\"oldText\":\"before\",\"path\":\"src/lib.rs\"}",
                    "origin": "built_in",
                },
            })),
            expected(json!({
                "type": "tool_call_finished",
                "content": {
                    "toolCallId": "tool-edit",
                    "toolName": "edit",
                    "isError": false,
                    "resultJson": "{\"changed\":true,\"path\":\"src/lib.rs\"}",
                    "truncated": false,
                },
            })),
        ];

        let mut returned = Vec::new();
        for expected_event in &events {
            let event = next_checked(&mut session);
            assert_eq!(&event, expected_event);
            returned.push(event);
        }
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));

        let expected_audits = vec![
            ToolAuditEntry {
                tool_call_id: "tool-bash".to_string(),
                tool_name: "bash".to_string(),
                phase: ToolAuditPhase::Started,
                arguments_json: Some(
                    "{\"command\":\"cargo test --locked\",\"timeout\":30}".to_string(),
                ),
                result_json: None,
                is_error: None,
                truncated: None,
            },
            ToolAuditEntry {
                tool_call_id: "tool-bash".to_string(),
                tool_name: "bash".to_string(),
                phase: ToolAuditPhase::Finished,
                arguments_json: None,
                result_json: Some("{\"exitCode\":0,\"stdout\":\"ok\"}".to_string()),
                is_error: Some(false),
                truncated: Some(false),
            },
            ToolAuditEntry {
                tool_call_id: "tool-edit".to_string(),
                tool_name: "edit".to_string(),
                phase: ToolAuditPhase::Started,
                arguments_json: Some(
                    "{\"newText\":\"after\",\"oldText\":\"before\",\"path\":\"src/lib.rs\"}"
                        .to_string(),
                ),
                result_json: None,
                is_error: None,
                truncated: None,
            },
            ToolAuditEntry {
                tool_call_id: "tool-edit".to_string(),
                tool_name: "edit".to_string(),
                phase: ToolAuditPhase::Updated,
                arguments_json: Some("{\"command\":\"raw-tool-args-never-leak\"}".to_string()),
                result_json: Some("\"RAW-TOOL-UPDATE-NEVER-LEAK\"".to_string()),
                is_error: None,
                truncated: Some(false),
            },
            ToolAuditEntry {
                tool_call_id: "tool-edit".to_string(),
                tool_name: "edit".to_string(),
                phase: ToolAuditPhase::Finished,
                arguments_json: None,
                result_json: Some("{\"changed\":true,\"path\":\"src/lib.rs\"}".to_string()),
                is_error: Some(false),
                truncated: Some(false),
            },
            ToolAuditEntry {
                tool_call_id: "tool-live".to_string(),
                tool_name: "bash".to_string(),
                phase: ToolAuditPhase::Updated,
                arguments_json: None,
                result_json: Some("{\"secret\":\"RAW-TOOL-RESULT-NEVER-LEAK\"}".to_string()),
                is_error: Some(true),
                truncated: Some(false),
            },
        ];
        assert_eq!(session.tool_audits(), expected_audits.as_slice());
        let audit_debug = format!("{:?}", session.tool_audits());
        assert!(!audit_debug.contains("RAW-UNKNOWN-FIELD-NEVER-LEAK"));

        for event in &returned {
            let text = serde_json::to_string(event).expect("serialize");
            assert!(!text.contains("RAW-TOOL"));
            assert!(!text.contains("partialResult"));
            assert!(!text.contains("raw-tool-args-never-leak"));
            assert_eq!(
                transcript_events(&transcript).len(),
                events.len(),
                "transcript contains exactly persisted tool events"
            );
        }
        assert_eq!(transcript_events(&transcript), events);
        let transcript_text = fs::read_to_string(&transcript).expect("transcript");
        assert!(!transcript_text.contains("RAW-TOOL"));
        assert!(!transcript_text.contains("raw-tool-args-never-leak"));
        assert_no_raw_frames_in_transcript(&transcript);
    }

    #[test]
    fn usage_facts_are_recorded_once_per_new_message_id() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        let (facts, recorder) = recorder_pair();
        session.set_usage_recorder(recorder);

        let cost_frame = json!({
            "type": "message_end",
            "messageId": "msg-usage-cost",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "With cost."}],
                "provider": "deepseek",
                "model": "deepseek-v4-flash",
                "usage": {
                    "input": 1200,
                    "output": 340,
                    "cacheRead": 100,
                    "cacheWrite": 50,
                    "totalTokens": 1690,
                    "reasoningTokens": 80,
                    "contextTokens": 2048,
                    "cost": {
                        "input": 0.0012,
                        "output": 0.0034,
                        "cacheRead": 0.0001,
                        "cacheWrite": 0.0002,
                        "total": 0.0049,
                    },
                },
                "stopReason": "stop",
            },
        });
        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(cost_frame.clone()),
                emit(cost_frame),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-usage-no-cost",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "No cost."}],
                        "provider": "zai",
                        "model": "glm-5",
                        "usage": {
                            "input": 100,
                            "output": 25,
                            "cacheRead": 0,
                            "cacheWrite": 0,
                            "totalTokens": 125,
                        },
                        "stopReason": "stop",
                    },
                })),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-usage-zero",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "Zero cost."}],
                        "provider": "deepseek",
                        "model": "deepseek-v4-flash",
                        "usage": {
                            "input": 5,
                            "output": 2,
                            "cacheRead": 0,
                            "cacheWrite": 0,
                            "totalTokens": 7,
                            "cost": {
                                "input": 0.0,
                                "output": 0.0,
                                "cacheRead": 0.0,
                                "cacheWrite": 0.0,
                                "total": 0.0,
                            },
                        },
                        "stopReason": "stop",
                    },
                })),
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-usage-none",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "No usage."}],
                        "provider": "deepseek",
                        "model": "deepseek-v4-flash",
                        "stopReason": "stop",
                    },
                })),
                emit(json!({
                    "type": "message_update",
                    "messageId": "msg-usage-delta",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "tok"}],
                        "provider": "deepseek",
                        "model": "deepseek-v4-flash",
                    },
                    "assistantMessageEvent": {
                        "type": "text_delta",
                        "contentIndex": 0,
                        "delta": "RAW-DELTA-NEVER-LEAK",
                    },
                })),
            ])),
        );
        session.prompt("start").expect("started");

        let cost_usage_json = json!({
            "inputTokens": 1200,
            "outputTokens": 340,
            "cacheReadTokens": 100,
            "cacheWriteTokens": 50,
            "totalTokens": 1690,
            "reasoningTokens": 80,
            "contextTokens": 2048,
            "costInputUsd": 0.0012,
            "costOutputUsd": 0.0034,
            "costCacheReadUsd": 0.0001,
            "costCacheWriteUsd": 0.0002,
            "costTotalUsd": 0.0049,
        });
        let no_cost_usage_json = json!({
            "inputTokens": 100,
            "outputTokens": 25,
            "cacheReadTokens": 0,
            "cacheWriteTokens": 0,
            "totalTokens": 125,
        });
        let zero_cost_usage_json = json!({
            "inputTokens": 5,
            "outputTokens": 2,
            "cacheReadTokens": 0,
            "cacheWriteTokens": 0,
            "totalTokens": 7,
            "costInputUsd": 0.0,
            "costOutputUsd": 0.0,
            "costCacheReadUsd": 0.0,
            "costCacheWriteUsd": 0.0,
            "costTotalUsd": 0.0,
        });

        let mut returned = Vec::new();
        for expected_event in [
            expected(json!({
                "type": "assistant_message",
                "content": {
                    "messageId": "msg-usage-cost",
                    "blocks": [{"type": "text", "content": {"text": "With cost."}}],
                    "stopReason": "stop",
                    "usage": cost_usage_json,
                },
            })),
            expected(json!({
                "type": "assistant_message",
                "content": {
                    "messageId": "msg-usage-cost",
                    "blocks": [{"type": "text", "content": {"text": "With cost."}}],
                    "stopReason": "stop",
                    "usage": cost_usage_json,
                },
            })),
            expected(json!({
                "type": "assistant_message",
                "content": {
                    "messageId": "msg-usage-no-cost",
                    "blocks": [{"type": "text", "content": {"text": "No cost."}}],
                    "stopReason": "stop",
                    "usage": no_cost_usage_json,
                },
            })),
            expected(json!({
                "type": "assistant_message",
                "content": {
                    "messageId": "msg-usage-zero",
                    "blocks": [{"type": "text", "content": {"text": "Zero cost."}}],
                    "stopReason": "stop",
                    "usage": zero_cost_usage_json,
                },
            })),
            expected(json!({
                "type": "assistant_message",
                "content": {
                    "messageId": "msg-usage-none",
                    "blocks": [{"type": "text", "content": {"text": "No usage."}}],
                    "stopReason": "stop",
                },
            })),
            expected(json!({
                "type": "assistant_delta",
                "content": {
                    "messageId": "msg-usage-delta",
                    "delta": "RAW-DELTA-NEVER-LEAK",
                },
            })),
        ] {
            let event = next_checked(&mut session);
            assert_eq!(event, expected_event);
            returned.push(event);
        }
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));

        let recorded = facts.lock().expect("facts").clone();
        assert_eq!(
            recorded,
            vec![
                UsageFact {
                    session_id: "event-stream".to_string(),
                    message_id: "msg-usage-cost".to_string(),
                    provider: Some(Provider::Deepseek),
                    model_id: Some("deepseek-v4-flash".to_string()),
                    usage: expected_usage(cost_usage_json),
                },
                UsageFact {
                    session_id: "event-stream".to_string(),
                    message_id: "msg-usage-no-cost".to_string(),
                    provider: Some(Provider::Zai),
                    model_id: Some("glm-5".to_string()),
                    usage: expected_usage(no_cost_usage_json),
                },
                UsageFact {
                    session_id: "event-stream".to_string(),
                    message_id: "msg-usage-zero".to_string(),
                    provider: Some(Provider::Deepseek),
                    model_id: Some("deepseek-v4-flash".to_string()),
                    usage: expected_usage(zero_cost_usage_json),
                },
            ]
        );
        let no_cost = &recorded[1].usage;
        assert_eq!(no_cost.cost_input_usd, None);
        assert_eq!(no_cost.cost_output_usd, None);
        assert_eq!(no_cost.cost_cache_read_usd, None);
        assert_eq!(no_cost.cost_cache_write_usd, None);
        assert_eq!(no_cost.cost_total_usd, None);
        assert_eq!(no_cost.reasoning_tokens, None);
        assert_eq!(no_cost.context_tokens, None);
        let zero = &recorded[2].usage;
        assert_eq!(zero.cost_input_usd, Some(0.0));
        assert_eq!(zero.cost_output_usd, Some(0.0));
        assert_eq!(zero.cost_cache_read_usd, Some(0.0));
        assert_eq!(zero.cost_cache_write_usd, Some(0.0));
        assert_eq!(zero.cost_total_usd, Some(0.0));

        let persisted = transcript_events(&transcript);
        assert_eq!(persisted.len(), 5);
        assert!(
            persisted
                .iter()
                .all(|event| matches!(event, SessionEvent::AssistantMessage(_)))
        );
        let transcript_text = fs::read_to_string(&transcript).expect("transcript");
        assert!(!transcript_text.contains("assistantMessageEvent"));
        assert!(!transcript_text.contains("RAW-DELTA-NEVER-LEAK"));
        assert_no_raw_frames_in_transcript(&transcript);
        for event in &returned {
            let text = serde_json::to_string(event).expect("serialize event");
            assert!(!text.contains("assistantMessageEvent"));
            assert!(!text.contains("\"type\":\"message_update\""));
        }

        // The agent crate owns no store; no SQLite or usage-table file may be
        // created under TESSIK_HOME by stream normalization.
        fn assert_no_store_files(dir: &Path) {
            if !dir.exists() {
                return;
            }
            for entry in fs::read_dir(dir).expect("read dir") {
                let entry = entry.expect("entry");
                let path = entry.path();
                if path.is_dir() {
                    assert_no_store_files(&path);
                } else {
                    let name = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    assert!(
                        !name.ends_with(".db")
                            && !name.ends_with(".sqlite")
                            && !name.ends_with(".sqlite3")
                            && !name.contains("usage"),
                        "unexpected store/usage file created: {}",
                        path.display()
                    );
                }
            }
        }
        assert_no_store_files(&world.tessik_home());
    }

    #[test]
    fn usage_recorder_errors_propagate_through_event_api() {
        struct FailingRecorder;
        impl UsageRecorder for FailingRecorder {
            fn record_usage(
                &mut self,
                _usage: UsageFact,
            ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
                Err("recorder rejected fact".into())
            }
        }
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        session.set_usage_recorder(Box::new(FailingRecorder));
        write_scenario(
            &session,
            &scenario_with_steps(json!([emit(json!({
                "type": "message_end",
                "messageId": "msg-usage-error",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "With usage."}],
                    "provider": "deepseek",
                    "model": "deepseek-v4-flash",
                    "usage": {
                        "input": 1,
                        "output": 1,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                        "totalTokens": 2,
                    },
                    "stopReason": "stop",
                },
            })),])),
        );
        session.prompt("start").expect("started");

        let error = session
            .next_event(EVENT_TIMEOUT)
            .expect_err("recorder failure must propagate");
        assert!(
            std::error::Error::source(&error).is_some(),
            "recorder error source must be preserved"
        );
        match error {
            SessionEventError::UsageRecorder(error) => {
                assert!(error.to_string().contains("recorder rejected fact"));
            }
            other => panic!("expected usage recorder error, got {other:?}"),
        }
        let event = next_checked(&mut session);
        assert!(matches!(event, SessionEvent::AssistantMessage(_)));
    }

    #[test]
    fn usage_recorder_retries_failed_fact_on_replayed_frame_and_records_once() {
        struct RetryingRecorder {
            attempts: Arc<Mutex<usize>>,
            facts: Arc<Mutex<Vec<UsageFact>>>,
        }
        impl UsageRecorder for RetryingRecorder {
            fn record_usage(
                &mut self,
                usage: UsageFact,
            ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
                let mut attempts = self.attempts.lock().expect("lock attempts");
                *attempts += 1;
                if *attempts == 1 {
                    return Err("first attempt rejected".into());
                }
                self.facts.lock().expect("lock facts").push(usage);
                Ok(())
            }
        }

        let attempts = Arc::new(Mutex::new(0usize));
        let facts = Arc::new(Mutex::new(Vec::new()));
        let recorder = Box::new(RetryingRecorder {
            attempts: Arc::clone(&attempts),
            facts: Arc::clone(&facts),
        });
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        session.set_usage_recorder(recorder);
        let retry_frame = json!({
            "type": "message_end",
            "messageId": "msg-usage-retry",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "Retried usage."}],
                "provider": "deepseek",
                "model": "deepseek-v4-flash",
                "usage": {
                    "input": 3,
                    "output": 4,
                    "cacheRead": 0,
                    "cacheWrite": 0,
                    "totalTokens": 7,
                },
                "stopReason": "stop",
            },
        });
        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(retry_frame.clone()),
                emit(retry_frame.clone()),
                emit(retry_frame),
            ])),
        );
        session.prompt("start").expect("started");

        let error = session
            .next_event(EVENT_TIMEOUT)
            .expect_err("first recorder attempt must fail");
        match error {
            SessionEventError::UsageRecorder(error) => {
                assert!(error.to_string().contains("first attempt rejected"));
            }
            other => panic!("expected usage recorder error, got {other:?}"),
        }
        for _ in 0..3 {
            let event = next_checked(&mut session);
            assert!(matches!(event, SessionEvent::AssistantMessage(_)));
        }
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));

        assert_eq!(*attempts.lock().expect("attempts"), 2);
        let recorded = facts.lock().expect("facts").clone();
        assert_eq!(
            recorded,
            vec![UsageFact {
                session_id: "event-stream".to_string(),
                message_id: "msg-usage-retry".to_string(),
                provider: Some(Provider::Deepseek),
                model_id: Some("deepseek-v4-flash".to_string()),
                usage: expected_usage(json!({
                    "inputTokens": 3,
                    "outputTokens": 4,
                    "cacheReadTokens": 0,
                    "cacheWriteTokens": 0,
                    "totalTokens": 7,
                })),
            }]
        );
    }

    #[test]
    fn usage_facts_without_recorder_are_buffered_once_for_take() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let frame = json!({
            "type": "message_end",
            "messageId": "msg-usage-pending",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "Pending usage."}],
                "provider": "zai",
                "model": "glm-5",
                "usage": {
                    "input": 8,
                    "output": 2,
                    "cacheRead": 0,
                    "cacheWrite": 0,
                    "totalTokens": 10,
                },
                "stopReason": "stop",
            },
        });
        write_scenario(
            &session,
            &scenario_with_steps(json!([emit(frame.clone()), emit(frame)])),
        );
        session.prompt("start").expect("started");

        for _ in 0..2 {
            let event = next_checked(&mut session);
            assert!(matches!(event, SessionEvent::AssistantMessage(_)));
        }
        let taken = session.take_usage_facts();
        assert_eq!(
            taken,
            vec![UsageFact {
                session_id: "event-stream".to_string(),
                message_id: "msg-usage-pending".to_string(),
                provider: Some(Provider::Zai),
                model_id: Some("glm-5".to_string()),
                usage: expected_usage(json!({
                    "inputTokens": 8,
                    "outputTokens": 2,
                    "cacheReadTokens": 0,
                    "cacheWriteTokens": 0,
                    "totalTokens": 10,
                })),
            }]
        );
        assert!(session.take_usage_facts().is_empty());
    }

    #[test]
    fn subscription_first_payload_is_snapshot_mid_turn_then_live_events() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        write_scenario(
            &session,
            &scenario_with_steps(json!([
                emit(json!({"type": "turn_start"})),
                emit(json!({
                    "type": "message_start",
                    "messageId": "msg-sub-live",
                    "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "Working on the task."}],
                    },
                })),
                emit(json!({
                    "type": "tool_execution_start",
                    "toolCallId": "tool-sub-live",
                    "toolName": "bash",
                    "args": {"command": "sleep 1"},
                })),
                emit(json!({
                    "type": "queue_update",
                    "steering": [{"text": "focus"}],
                    "followUp": [],
                    "liveSteered": 0,
                })),
            ])),
        );
        session.prompt("start").expect("started");

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "tool_call_started",
                "content": {
                    "toolCallId": "tool-sub-live",
                    "toolName": "bash",
                    "argumentsJson": "{\"command\":\"sleep 1\"}",
                    "origin": "built_in",
                },
            }))
        );

        let (snapshot, live) = {
            let mut subscription = session.subscribe();
            let snapshot = subscription
                .next_event(EVENT_TIMEOUT)
                .expect("first subscription payload is snapshot");
            let live = subscription
                .next_event(EVENT_TIMEOUT)
                .expect("second subscription payload is live event");
            (snapshot, live)
        };

        assert_eq!(
            snapshot,
            expected(json!({
                "type": "session_snapshot",
                "content": {
                    "state": "busy",
                    "activeMessage": {
                        "messageId": "msg-sub-live",
                        "blocks": [
                            {"type": "text", "content": {"text": "Working on the task."}},
                        ],
                    },
                    "pendingTools": [{"toolCallId": "tool-sub-live", "toolName": "bash"}],
                },
            }))
        );
        assert_eq!(
            live,
            expected(json!({
                "type": "steering_updated",
                "content": {"queuedSteering": 1, "queuedFollowUp": 0, "liveSteered": 0},
            }))
        );
    }

    #[test]
    fn exited_child_queues_exited_status_and_process_exited_before_error() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let transcript = session.prepared().paths().transcript_path.clone();
        write_scenario(
            &session,
            &scenario_with_prompt_steps(json!([
                emit(json!({
                    "type": "message_end",
                    "messageId": "msg-before-crash",
                    "message": {
                        "role": "user",
                        "content": [{"type": "text", "text": "before crash"}],
                    },
                })),
                {"op": "crash", "code": 7},
            ])),
        );
        session
            .prompt("before crash")
            .expect("scripted prompt command");

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "user_message",
                "content": {
                    "messageId": "msg-before-crash",
                    "text": "before crash",
                    "steering": false,
                },
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "exited"},
            }))
        );
        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "process_exited",
                "content": {"exitCode": 7},
            }))
        );
        assert_eq!(session.status(), SessionStatusState::Exited);
        assert_eq!(
            session.snapshot_event(),
            expected(json!({
                "type": "session_snapshot",
                "content": {"state": "exited", "pendingTools": []},
            }))
        );
        let error = session
            .next_event(EVENT_TIMEOUT)
            .expect_err("process exit error propagates after exited status");
        assert_eq!(
            error,
            SessionEventError::Rpc(RpcFailure::ProcessExited { code: Some(7) })
        );
        let repeated = session
            .next_event(EVENT_TIMEOUT)
            .expect_err("terminal error remains observable");
        assert_eq!(repeated, error);

        assert_eq!(transcript_events(&transcript).len(), 1);
        assert_no_raw_frames_in_transcript(&transcript);
        session.dispose();
    }

    #[test]
    fn dispose_queues_exited_status_before_disposed_error() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        write_scenario(&session, &scenario_with_steps(json!([])));
        session.prompt("start").expect("started");
        session.dispose();

        assert_eq!(
            next_checked(&mut session),
            expected(json!({
                "type": "session_status",
                "content": {"state": "exited"},
            }))
        );
        assert_eq!(session.status(), SessionStatusState::Exited);
        let error = session
            .next_event(EVENT_TIMEOUT)
            .expect_err("disposed terminal error");
        assert_eq!(error, SessionEventError::Rpc(RpcFailure::Disposed));
    }

    #[test]
    fn crashed_session_emits_process_exited_only_for_itself_while_sibling_keeps_serving() {
        let world = TestWorld::new();
        let mut crashed = world.open_named("crash-isolation-a", SessionProfile::mind());
        let mut healthy = world.open_named("crash-isolation-b", SessionProfile::mind());
        let healthy_obs_path = observation_path(&healthy);
        write_scenario(
            &crashed,
            &json!({
                "onCommand": {
                    "prompt": [
                        emit(json!({"type": "turn_start"})),
                        emit(json!({
                            "type": "message_end",
                            "messageId": "msg-a-before-crash",
                            "message": {
                                "role": "user",
                                "content": [{"type": "text", "text": "crash A"}],
                            },
                        })),
                        {"op": "crash", "code": 13},
                    ],
                },
            }),
        );
        write_scenario(
            &healthy,
            &json!({
                "onCommand": {
                    "prompt": [
                        emit(json!({"type": "turn_start"})),
                        emit(json!({
                            "type": "message_end",
                            "messageId": "msg-b-healthy",
                            "message": {
                                "role": "user",
                                "content": [{"type": "text", "text": "serve B"}],
                            },
                        })),
                        emit(json!({"type": "turn_end"})),
                    ],
                },
            }),
        );

        healthy.prompt("warm up").expect("healthy first prompt");
        assert_eq!(
            next_checked(&mut healthy),
            expected(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            }))
        );
        assert_eq!(
            next_checked(&mut healthy),
            expected(json!({
                "type": "user_message",
                "content": {
                    "messageId": "msg-b-healthy",
                    "text": "serve B",
                    "steering": false,
                },
            }))
        );
        assert_eq!(
            next_checked(&mut healthy),
            expected(json!({
                "type": "session_status",
                "content": {"state": "idle"},
            }))
        );
        let healthy_pid = observation_pid(&read_observation(&healthy_obs_path));
        assert!(pid_alive(healthy_pid));

        crashed.prompt("crash A").expect("crash prompt");
        assert_eq!(
            next_checked(&mut crashed),
            expected(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            }))
        );
        assert_eq!(
            next_checked(&mut crashed),
            expected(json!({
                "type": "user_message",
                "content": {
                    "messageId": "msg-a-before-crash",
                    "text": "crash A",
                    "steering": false,
                },
            }))
        );
        assert_eq!(
            next_checked(&mut crashed),
            expected(json!({
                "type": "session_status",
                "content": {"state": "exited"},
            }))
        );
        assert_eq!(
            next_checked(&mut crashed),
            expected(json!({
                "type": "process_exited",
                "content": {"exitCode": 13},
            }))
        );
        assert_eq!(
            crashed.next_event(EVENT_TIMEOUT),
            Err(SessionEventError::Rpc(RpcFailure::ProcessExited {
                code: Some(13),
            }))
        );
        assert_eq!(crashed.status(), SessionStatusState::Exited);
        assert_eq!(crashed.state(), SessionState::Prepared);
        assert!(!crashed.is_spawned());

        assert!(healthy.is_spawned());
        assert_eq!(healthy.status(), SessionStatusState::Idle);
        let healthy_observation = read_observation(&healthy_obs_path);
        assert_eq!(observation_pid(&healthy_observation), healthy_pid);
        assert!(healthy_observation["lifecycle"]["exited"].is_null());
        assert!(pid_alive(healthy_pid));

        healthy
            .prompt("serve after sibling crash")
            .expect("healthy second prompt");
        let busy = next_checked(&mut healthy);
        let message = next_checked(&mut healthy);
        let idle = next_checked(&mut healthy);
        assert_eq!(
            busy,
            expected(json!({
                "type": "session_status",
                "content": {"state": "busy"},
            }))
        );
        assert_eq!(
            message,
            expected(json!({
                "type": "user_message",
                "content": {
                    "messageId": "msg-b-healthy",
                    "text": "serve B",
                    "steering": false,
                },
            }))
        );
        assert_eq!(
            idle,
            expected(json!({
                "type": "session_status",
                "content": {"state": "idle"},
            }))
        );
        for event in [&busy, &message, &idle] {
            assert!(
                !matches!(event, SessionEvent::ProcessExited(_)),
                "healthy Session stream must not emit process_exited: {event:?}"
            );
        }
        assert_eq!(healthy.status(), SessionStatusState::Idle);
        assert!(healthy.is_spawned());
        assert_eq!(
            observation_pid(&read_observation(&healthy_obs_path)),
            healthy_pid
        );
        assert!(pid_alive(healthy_pid));

        healthy.dispose();
        crashed.dispose();
    }

    #[test]
    fn prepared_session_next_event_refuses_without_spawning() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        let obs_path = session
            .prepared()
            .paths()
            .home
            .join("standin-observation.json");
        write_scenario(
            &session,
            &scenario_with_steps(json!([emit(json!({
                "type": "message_end",
                "messageId": "msg-never-spawn",
                "message": {
                    "role": "user",
                    "content": [{"type": "text", "text": "never spawned"}],
                },
            }))])),
        );

        assert_eq!(
            session.next_event(EVENT_TIMEOUT),
            Err(SessionEventError::NotStarted)
        );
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
                    .expect("first subscription payload is snapshot"),
                expected(json!({
                    "type": "session_snapshot",
                    "content": {"state": "idle", "pendingTools": []},
                }))
            );
        }
        assert!(
            !obs_path.exists(),
            "reading a Prepared Session must not spawn"
        );
        assert_eq!(session.state(), SessionState::Prepared);
        assert!(!session.is_spawned());
    }

    #[test]
    fn next_event_times_out_without_events_and_exposes_idle_snapshot() {
        let world = TestWorld::new();
        let mut session = world.open(SessionProfile::mind());
        write_scenario(&session, &scenario_with_steps(json!([])));

        assert_eq!(session.status(), SessionStatusState::Idle);
        assert_eq!(
            session.snapshot_event(),
            expected(json!({
                "type": "session_snapshot",
                "content": {"state": "idle", "pendingTools": []},
            }))
        );
        session.prompt("start").expect("started");
        let timeout = Duration::from_millis(50);
        let error = session
            .next_event(timeout)
            .expect_err("no scripted events should time out");
        assert_eq!(error, SessionEventError::Timeout { timeout });
        assert_eq!(session.status(), SessionStatusState::Idle);
        assert_eq!(
            session.snapshot_event(),
            expected(json!({
                "type": "session_snapshot",
                "content": {"state": "idle", "pendingTools": []},
            }))
        );
        session.dispose();
    }
}
