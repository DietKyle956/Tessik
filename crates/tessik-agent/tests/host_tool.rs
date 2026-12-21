//! End-to-end host tool bridge tests through the real `tessik-omp-standin`
//! child over pipes. Raw frames never leave the adapter; tests assert the
//! outbound `host_tool_result` frames observed by the stand-in, typed failures,
//! redaction, cancellation, bounds, and core-gate authority.

#[cfg(unix)]
mod unix {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex, mpsc};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use tessik_agent::SessionEventError;
    use tessik_agent::host_tool::{HostToolCancel, HostToolFailure};
    use tessik_agent::launch::{HostEnvironment, SessionModel, SessionProfile, SessionRequest};
    use tessik_agent::omp::VerifiedOmpBinary;
    use tessik_agent::rpc::limits::RpcLimits;
    use tessik_agent::session::Session;
    use tessik_contract::{Provider, SessionEvent};
    use tessik_core::keychain::{Keychain, KeychainError};
    use tessik_core::redaction::REDACTED;
    use tessik_core::secret::Secret;
    use tessik_core::{HostToolCall, HostToolHandler, HostToolRefusal, HostToolScope};

    const STANDIN_PATH: &str = env!("CARGO_BIN_EXE_tessik-omp-standin");
    const OMP_VERSION: &str = "18.12.6";
    const EVENT_TIMEOUT: Duration = Duration::from_secs(5);
    const PUMP_TIMEOUT: Duration = Duration::from_millis(20);
    const QUIET_TIMEOUT: Duration = Duration::from_millis(80);
    const PROVIDER_SECRET: &str = "host-tool-provider-secret-sentinel-7a3f9c2e1b";
    const ARGUMENT_SENTINEL: &str = "argument-sentinel-never-leak-4d2a";
    const RESULT_MARKER: &str = "host-tool-result-received";

    struct FakeKeychain {
        entries: BTreeMap<String, Secret>,
    }

    impl FakeKeychain {
        fn new() -> Self {
            let mut entries = BTreeMap::new();
            entries.insert("deepseek".to_string(), Secret::new(PROVIDER_SECRET));
            entries.insert("zai".to_string(), Secret::new("host-tool-zai-secret-9c1e"));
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

    struct TestWorld {
        dir: tempfile::TempDir,
        keychain: FakeKeychain,
    }

    impl TestWorld {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().expect("tempdir"),
                keychain: FakeKeychain::new(),
            }
        }

        fn tessik_home(&self) -> PathBuf {
            self.dir.path().join("tessik-state")
        }

        fn open(
            &self,
            profile: SessionProfile,
            handler: Arc<dyn HostToolHandler>,
            limits: RpcLimits,
        ) -> Session<'_> {
            let tessik_home = self.tessik_home();
            let worktree = self.dir.path().join("worktree");
            if !profile.is_mind() {
                fs::create_dir_all(&worktree).expect("worktree");
            }
            let request = SessionRequest::new(
                &tessik_home,
                "host-tool",
                profile,
                SessionModel::new(Provider::Deepseek, "deepseek-v4-flash", "high").expect("model"),
                "system prompt",
                (!profile.is_mind()).then_some(worktree.as_path()),
            );
            Session::open(
                request,
                HostEnvironment::new("Host Author", "host@example.test", "Host Committer"),
                VerifiedOmpBinary {
                    path: PathBuf::from(STANDIN_PATH),
                    version: OMP_VERSION.to_string(),
                },
                &self.keychain,
                Vec::new(),
                handler,
                limits,
            )
            .expect("open session")
        }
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

    fn base_scenario(profile: SessionProfile) -> Value {
        json!({
            "getState": {
                "statefulTools": true,
                "builtinTools": builtin_tools(profile),
            },
        })
    }

    fn notice_step(message: &str) -> Value {
        json!({
            "op": "emit",
            "frame": {"type": "notice", "level": "info", "message": message},
        })
    }

    fn emit(frame: Value) -> Value {
        json!({"op": "emit", "frame": frame})
    }

    fn host_call_step(id: &str, tool_call_id: &str, tool_name: &str, arguments: Value) -> Value {
        json!({
            "op": "emitHostToolCall",
            "id": id,
            "toolCallId": tool_call_id,
            "toolName": tool_name,
            "arguments": arguments,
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

    fn try_read_observation(path: &Path) -> Option<Value> {
        let bytes = fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn wait_for_observation(path: &Path, predicate: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + EVENT_TIMEOUT;
        loop {
            if let Some(observation) = try_read_observation(path)
                && predicate(&observation)
            {
                return observation;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for observation {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn host_tool_results(observation: &Value) -> &Vec<Value> {
        observation["lifecycle"]["hostToolResults"]
            .as_array()
            .expect("hostToolResults array")
    }

    fn result_text(result: &Value) -> &str {
        result["content"][0]["text"].as_str().expect("result text")
    }

    fn result_json(result: &Value) -> Value {
        serde_json::from_str(result_text(result)).expect("result text is JSON")
    }

    fn assert_single_text_block(result: &Value) {
        let content = result["content"]
            .as_array()
            .expect("content array is present");
        assert_eq!(content.len(), 1, "exactly one content block");
        assert_eq!(content[0]["type"], "text");
        assert!(content[0]["text"].is_string());
    }

    fn result_by_id<'a>(results: &'a [Value], id: &str) -> &'a Value {
        results
            .iter()
            .find(|result| result["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("missing host_tool_result for id {id}: {results:?}"))
    }

    fn result_ids(results: &[Value]) -> BTreeSet<String> {
        results
            .iter()
            .map(|result| result["id"].as_str().expect("string result id").to_string())
            .collect()
    }

    fn pump_host_frames(session: &mut Session<'_>) {
        match session.next_event(PUMP_TIMEOUT) {
            Ok(SessionEvent::Notice(_)) | Err(SessionEventError::Timeout { .. }) => {}
            other => panic!("unexpected pump outcome: {other:?}"),
        }
    }

    fn collect_notices(session: &mut Session<'_>, count: usize) {
        let deadline = Instant::now() + EVENT_TIMEOUT;
        let mut seen = 0usize;
        while seen < count {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out collecting result notices");
            match session.next_event(remaining) {
                Ok(SessionEvent::Notice(_)) => seen += 1,
                Ok(_) => {}
                Err(error) => panic!("failed collecting result notice: {error:?}"),
            }
        }
    }

    struct RecordingHandler {
        scope: HostToolScope,
        calls: Arc<Mutex<Vec<HostToolCall>>>,
        invocations: Arc<AtomicUsize>,
    }

    impl RecordingHandler {
        fn new(scope: HostToolScope) -> (Self, Arc<Mutex<Vec<HostToolCall>>>, Arc<AtomicUsize>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let invocations = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    scope,
                    calls: Arc::clone(&calls),
                    invocations: Arc::clone(&invocations),
                },
                calls,
                invocations,
            )
        }
    }

    impl HostToolHandler for RecordingHandler {
        fn scope(&self) -> &HostToolScope {
            &self.scope
        }

        fn handle(&self, call: &HostToolCall) -> Result<Value, HostToolRefusal> {
            self.invocations.fetch_add(1, Ordering::SeqCst);
            self.calls.lock().expect("calls lock").push(call.clone());
            Ok(json!({
                "received": call.id,
                "toolCallId": call.tool_call_id,
                "toolName": call.tool_name,
                "arguments": call.arguments,
            }))
        }
    }

    struct Gate {
        open: Mutex<bool>,
        condvar: Condvar,
    }

    impl Gate {
        fn new() -> Self {
            Self {
                open: Mutex::new(false),
                condvar: Condvar::new(),
            }
        }

        fn release(&self) {
            let mut open = self.open.lock().expect("gate lock");
            *open = true;
            drop(open);
            self.condvar.notify_all();
        }

        fn wait(&self) {
            let mut open = self.open.lock().expect("gate lock");
            while !*open {
                open = self.condvar.wait(open).expect("gate wait");
            }
        }
    }

    struct BlockingHandler {
        scope: HostToolScope,
        gate: Arc<Gate>,
        invocations: Arc<AtomicUsize>,
        started: mpsc::Sender<String>,
    }

    impl HostToolHandler for BlockingHandler {
        fn scope(&self) -> &HostToolScope {
            &self.scope
        }

        fn handle(&self, call: &HostToolCall) -> Result<Value, HostToolRefusal> {
            self.invocations.fetch_add(1, Ordering::SeqCst);
            let _ = self.started.send(call.id.clone());
            self.gate.wait();
            Ok(json!({"id": call.id}))
        }
    }

    fn blocking_handler(
        scope: HostToolScope,
    ) -> (
        Arc<dyn HostToolHandler>,
        Arc<Gate>,
        Arc<AtomicUsize>,
        mpsc::Receiver<String>,
    ) {
        let gate = Arc::new(Gate::new());
        let invocations = Arc::new(AtomicUsize::new(0));
        let (started, receiver) = mpsc::channel();
        let handler: Arc<dyn HostToolHandler> = Arc::new(BlockingHandler {
            scope,
            gate: Arc::clone(&gate),
            invocations: Arc::clone(&invocations),
            started,
        });
        (handler, gate, invocations, receiver)
    }

    fn wait_started(receiver: &mpsc::Receiver<String>, count: usize) -> Vec<String> {
        let mut ids = Vec::with_capacity(count);
        for _ in 0..count {
            ids.push(
                receiver
                    .recv_timeout(EVENT_TIMEOUT)
                    .expect("handler invocation started"),
            );
        }
        ids
    }

    fn mind_scope() -> HostToolScope {
        HostToolScope::Mind
    }

    fn drone_scope() -> HostToolScope {
        HostToolScope::Drone {
            task_id: "task-1".to_string(),
            drone_id: "drone-1".to_string(),
        }
    }

    #[test]
    fn rpc_limits_default_host_tool_bounds_match_core_constants() {
        let limits = RpcLimits::default();
        assert_eq!(limits.max_pending_host_tool_calls, 32);
        assert_eq!(
            limits.max_pending_host_tool_calls,
            tessik_core::MAX_PENDING_HOST_TOOL_CALLS
        );
        assert_eq!(limits.host_tool_call_timeout, Duration::from_secs(30));
        assert_eq!(
            limits.host_tool_call_timeout,
            tessik_core::HOST_TOOL_CALL_TIMEOUT
        );
    }

    #[test]
    fn calls_correlate_by_host_tool_call_id_and_return_serialized_json_text() {
        let world = TestWorld::new();
        let (handler, calls, invocations) = RecordingHandler::new(mind_scope());
        let mut session = world.open(
            SessionProfile::mind(),
            Arc::new(handler),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario(SessionProfile::mind());
        scenario["steps"] = json!([
            host_call_step(
                "host-call-1",
                "provider-call-9",
                "read_guidance",
                json!({"section": "rules", "taskId": "other-task"}),
            ),
            emit(json!({
                "type": "host_tool_call",
                "id": "host-call-2",
                "toolName": "create_task",
                "arguments": {"taskId": "another-task"},
            })),
        ]);
        scenario["onCommand"] = json!({
            "host_tool_result": [notice_step(RESULT_MARKER)],
        });
        write_scenario(&session, &scenario);

        collect_notices(&mut session, 2);
        let observation = wait_for_observation(&obs_path, |observation| {
            host_tool_results(observation).len() == 2
        });
        let results = host_tool_results(&observation);

        let first = result_by_id(results, "host-call-1");
        assert_single_text_block(first);
        assert_eq!(first["type"], "host_tool_result");
        assert_eq!(first["toolCallId"], "provider-call-9");
        assert!(first.get("isError").is_none());
        assert_eq!(
            result_json(first),
            json!({
                "received": "host-call-1",
                "toolCallId": "provider-call-9",
                "toolName": "read_guidance",
                "arguments": {"section": "rules", "taskId": "other-task"},
            })
        );

        let second = result_by_id(results, "host-call-2");
        assert_single_text_block(second);
        assert!(second.get("toolCallId").is_none());
        assert!(second.get("isError").is_none());
        assert_eq!(
            result_json(second),
            json!({
                "received": "host-call-2",
                "toolCallId": null,
                "toolName": "create_task",
                "arguments": {"taskId": "another-task"},
            })
        );

        assert_eq!(invocations.load(Ordering::SeqCst), 2);
        let recorded = calls.lock().expect("calls lock").clone();
        assert_eq!(recorded.len(), 2);
        let by_id: BTreeMap<&str, &HostToolCall> = recorded
            .iter()
            .map(|call| (call.id.as_str(), call))
            .collect();
        assert_eq!(
            by_id["host-call-1"].tool_call_id.as_deref(),
            Some("provider-call-9")
        );
        assert_eq!(by_id["host-call-2"].tool_call_id, None);
        assert_eq!(session.pending_host_tool_calls(), 0);
        assert!(session.take_host_tool_failures().is_empty());
        session.dispose();
    }

    #[test]
    fn drone_gate_refuses_forbidden_and_cross_task_calls_without_side_effects() {
        let world = TestWorld::new();
        let (handler, calls, invocations) = RecordingHandler::new(drone_scope());
        let mut session = world.open(
            SessionProfile::drone(),
            Arc::new(handler),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario(SessionProfile::drone());
        scenario["steps"] = json!([
            host_call_step(
                "forbidden",
                "tc-forbidden",
                "create_task",
                json!({"taskId": "task-1"}),
            ),
            host_call_step(
                "cross-task",
                "tc-cross",
                "submit_report",
                json!({"taskId": "other-task", "summary": "no"}),
            ),
            host_call_step(
                "own-task",
                "tc-own",
                "submit_report",
                json!({"taskId": "task-1", "droneId": "drone-1", "summary": "ok"}),
            ),
        ]);
        scenario["onCommand"] = json!({
            "host_tool_result": [notice_step(RESULT_MARKER)],
        });
        write_scenario(&session, &scenario);

        collect_notices(&mut session, 3);
        let observation = wait_for_observation(&obs_path, |observation| {
            host_tool_results(observation).len() == 3
        });
        let results = host_tool_results(&observation);

        let forbidden = result_by_id(results, "forbidden");
        assert_single_text_block(forbidden);
        assert_eq!(forbidden["isError"], true);
        assert_eq!(result_json(forbidden)["code"], "unauthorized_tool");

        let cross_task = result_by_id(results, "cross-task");
        assert_single_text_block(cross_task);
        assert_eq!(cross_task["isError"], true);
        assert_eq!(result_json(cross_task)["code"], "scope_mismatch");

        let own_task = result_by_id(results, "own-task");
        assert_single_text_block(own_task);
        assert!(own_task.get("isError").is_none());
        assert_eq!(result_json(own_task)["toolName"], "submit_report");

        assert_eq!(invocations.load(Ordering::SeqCst), 1);
        let recorded = calls.lock().expect("calls lock").clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].id, "own-task");

        let failures = session.take_host_tool_failures();
        assert_eq!(failures.len(), 2);
        let codes: BTreeSet<String> = failures
            .iter()
            .map(|failure| match failure {
                HostToolFailure::Refused { code } => code.clone(),
                other => panic!("expected gate refusal, got {other:?}"),
            })
            .collect();
        assert_eq!(
            codes,
            BTreeSet::from([
                "unauthorized_tool".to_string(),
                "scope_mismatch".to_string()
            ])
        );
        session.dispose();
    }

    #[test]
    fn pending_bound_refuses_the_33rd_call_and_only_runs_32_handlers() {
        let world = TestWorld::new();
        let (handler, gate, invocations, started) = blocking_handler(mind_scope());
        let mut session = world.open(SessionProfile::mind(), handler, RpcLimits::default());
        let obs_path = observation_path(&session);
        let steps: Vec<Value> = (0..33)
            .map(|index| {
                host_call_step(
                    &format!("call-{index}"),
                    &format!("tc-{index}"),
                    "read_guidance",
                    json!({"index": index}),
                )
            })
            .collect();
        let mut scenario = base_scenario(SessionProfile::mind());
        scenario["steps"] = Value::Array(steps);
        scenario["onCommand"] = json!({
            "host_tool_result": [notice_step(RESULT_MARKER)],
        });
        write_scenario(&session, &scenario);

        pump_host_frames(&mut session);
        let started_ids = wait_started(&started, 32);
        assert_eq!(started_ids.len(), 32);
        assert_eq!(session.pending_host_tool_calls(), 32);
        assert_eq!(invocations.load(Ordering::SeqCst), 32);
        let observation = wait_for_observation(&obs_path, |observation| {
            !host_tool_results(observation).is_empty()
        });
        let refusal = result_by_id(host_tool_results(&observation), "call-32");
        assert_single_text_block(refusal);
        assert_eq!(refusal["isError"], true);
        assert_eq!(result_json(refusal)["code"], "too_many_pending");

        let failures = session.take_host_tool_failures();
        assert_eq!(failures, vec![HostToolFailure::TooManyPending]);

        gate.release();
        let observation = wait_for_observation(&obs_path, |observation| {
            host_tool_results(observation).len() == 33
        });
        let results = host_tool_results(&observation);
        let expected_ids: BTreeSet<String> = (0..33).map(|index| format!("call-{index}")).collect();
        assert_eq!(result_ids(results), expected_ids);
        for index in 0..32 {
            let result = result_by_id(results, &format!("call-{index}"));
            assert_single_text_block(result);
            assert!(result.get("isError").is_none());
            assert_eq!(result_json(result), json!({"id": format!("call-{index}")}));
        }
        assert_eq!(invocations.load(Ordering::SeqCst), 32);

        let cleanup_deadline = Instant::now() + EVENT_TIMEOUT;
        while session.pending_host_tool_calls() > 0 {
            assert!(
                Instant::now() < cleanup_deadline,
                "pending calls did not clear"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(session.take_host_tool_failures().is_empty());
        session.dispose();
    }

    #[test]
    fn duplicate_pending_id_is_refused_without_invoking_handler_again() {
        let world = TestWorld::new();
        let (handler, gate, invocations, started) = blocking_handler(mind_scope());
        let mut session = world.open(SessionProfile::mind(), handler, RpcLimits::default());
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario(SessionProfile::mind());
        scenario["steps"] = json!([
            host_call_step("duplicate", "tc-1", "read_guidance", json!({})),
            host_call_step("duplicate", "tc-2", "read_guidance", json!({})),
        ]);
        scenario["onCommand"] = json!({
            "host_tool_result": [notice_step(RESULT_MARKER)],
        });
        write_scenario(&session, &scenario);

        pump_host_frames(&mut session);
        let started_ids = wait_started(&started, 1);
        assert_eq!(started_ids, vec!["duplicate".to_string()]);
        let observation = wait_for_observation(&obs_path, |observation| {
            host_tool_results(observation).len() == 1
        });
        let refusal = result_by_id(host_tool_results(&observation), "duplicate");
        assert_eq!(refusal["isError"], true);
        assert_eq!(result_json(refusal)["code"], "duplicate_pending_call");
        assert_eq!(session.pending_host_tool_calls(), 1);
        assert_eq!(invocations.load(Ordering::SeqCst), 1);
        let failures = session.take_host_tool_failures();
        assert_eq!(
            failures,
            vec![HostToolFailure::Refused {
                code: "duplicate_pending_call".to_string(),
            }]
        );

        gate.release();
        let observation = wait_for_observation(&obs_path, |observation| {
            host_tool_results(observation).len() == 2
        });
        let success = host_tool_results(&observation)
            .iter()
            .find(|result| result.get("isError").is_none())
            .expect("successful result for first pending call");
        assert_eq!(success["toolCallId"], "tc-1");
        assert!(session.pending_host_tool_calls() == 0);
        session.dispose();
    }

    #[test]
    fn timeout_sends_error_result_records_typed_failure_and_ignores_late_completion() {
        let world = TestWorld::new();
        let (handler, gate, invocations, started) = blocking_handler(mind_scope());
        let limits = RpcLimits {
            host_tool_call_timeout: Duration::from_millis(120),
            ..RpcLimits::default()
        };
        let mut session = world.open(SessionProfile::mind(), handler, limits);
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario(SessionProfile::mind());
        scenario["steps"] = json!([host_call_step(
            "call-timeout",
            "tc-timeout",
            "read_guidance",
            json!({}),
        )]);
        scenario["onCommand"] = json!({
            "host_tool_result": [notice_step(RESULT_MARKER)],
        });
        write_scenario(&session, &scenario);

        pump_host_frames(&mut session);
        let started_ids = wait_started(&started, 1);
        assert_eq!(started_ids, vec!["call-timeout".to_string()]);
        assert_eq!(session.pending_host_tool_calls(), 1);

        collect_notices(&mut session, 1);
        let observation = wait_for_observation(&obs_path, |observation| {
            host_tool_results(observation).len() == 1
        });
        let timeout_result = result_by_id(host_tool_results(&observation), "call-timeout");
        assert_single_text_block(timeout_result);
        assert_eq!(timeout_result["isError"], true);
        assert_eq!(timeout_result["toolCallId"], "tc-timeout");
        assert_eq!(result_json(timeout_result)["code"], "host_tool_timeout");
        assert_eq!(session.pending_host_tool_calls(), 0);
        assert_eq!(
            session.take_host_tool_failures(),
            vec![HostToolFailure::Timeout]
        );

        gate.release();
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));
        assert_eq!(invocations.load(Ordering::SeqCst), 1);
        let observation = try_read_observation(&obs_path).expect("observation readable");
        assert_eq!(host_tool_results(&observation).len(), 1);
        session.dispose();
    }

    #[test]
    fn host_tool_cancel_drops_pending_call_and_ignores_late_result() {
        let world = TestWorld::new();
        let (handler, gate, invocations, started) = blocking_handler(mind_scope());
        let mut session = world.open(SessionProfile::mind(), handler, RpcLimits::default());
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario(SessionProfile::mind());
        scenario["steps"] = json!([host_call_step(
            "call-cancel",
            "tc-cancel",
            "read_guidance",
            json!({}),
        )]);
        scenario["onCommand"] = json!({
            "host_tool_result": [notice_step(RESULT_MARKER)],
            "emit_cancel": [emit(json!({
                "type": "host_tool_cancel",
                "id": "call-cancel",
                "toolCallId": "tc-cancel",
            }))],
        });
        write_scenario(&session, &scenario);

        pump_host_frames(&mut session);
        assert_eq!(wait_started(&started, 1), vec!["call-cancel".to_string()]);
        assert_eq!(session.pending_host_tool_calls(), 1);

        session
            .connection()
            .expect("connection")
            .send_command("emit_cancel", json!({}))
            .expect("trigger cancel");
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));
        assert_eq!(session.pending_host_tool_calls(), 0);
        assert_eq!(
            session.take_host_tool_failures(),
            vec![HostToolFailure::Cancelled {
                reason: HostToolCancel::HostToolCancel,
            }]
        );

        gate.release();
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));
        assert_eq!(invocations.load(Ordering::SeqCst), 1);
        let observation = try_read_observation(&obs_path).expect("observation readable");
        assert!(host_tool_results(&observation).is_empty());
        session.dispose();
    }

    #[test]
    fn turn_abort_drops_pending_call_with_turn_abort_reason() {
        let world = TestWorld::new();
        let (handler, gate, invocations, started) = blocking_handler(mind_scope());
        let mut session = world.open(SessionProfile::mind(), handler, RpcLimits::default());
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario(SessionProfile::mind());
        scenario["steps"] = json!([host_call_step(
            "call-abort",
            "tc-abort",
            "read_guidance",
            json!({}),
        )]);
        scenario["onCommand"] = json!({
            "host_tool_result": [notice_step(RESULT_MARKER)],
        });
        write_scenario(&session, &scenario);

        pump_host_frames(&mut session);
        assert_eq!(wait_started(&started, 1), vec!["call-abort".to_string()]);
        session.abort().expect("abort command succeeds");
        assert_eq!(session.pending_host_tool_calls(), 0);
        assert_eq!(
            session.take_host_tool_failures(),
            vec![HostToolFailure::Cancelled {
                reason: HostToolCancel::TurnAbort,
            }]
        );

        gate.release();
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Err(SessionEventError::Timeout { .. })
        ));
        assert_eq!(invocations.load(Ordering::SeqCst), 1);
        let observation = try_read_observation(&obs_path).expect("observation readable");
        assert!(host_tool_results(&observation).is_empty());
        session.dispose();
    }

    #[test]
    fn dispose_drops_pending_call_with_disposed_reason() {
        let world = TestWorld::new();
        let (handler, gate, invocations, started) = blocking_handler(mind_scope());
        let mut session = world.open(SessionProfile::mind(), handler, RpcLimits::default());
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario(SessionProfile::mind());
        scenario["steps"] = json!([host_call_step(
            "call-dispose",
            "tc-dispose",
            "read_guidance",
            json!({}),
        )]);
        scenario["onCommand"] = json!({
            "host_tool_result": [notice_step(RESULT_MARKER)],
        });
        write_scenario(&session, &scenario);

        pump_host_frames(&mut session);
        assert_eq!(wait_started(&started, 1), vec!["call-dispose".to_string()]);
        session.dispose();
        assert_eq!(session.pending_host_tool_calls(), 0);
        assert_eq!(
            session.take_host_tool_failures(),
            vec![HostToolFailure::Cancelled {
                reason: HostToolCancel::Disposed,
            }]
        );

        gate.release();
        assert_eq!(invocations.load(Ordering::SeqCst), 1);
        assert!(matches!(
            session.next_event(QUIET_TIMEOUT),
            Ok(SessionEvent::SessionStatus(_))
        ));
        let observation = try_read_observation(&obs_path).expect("observation readable");
        assert!(host_tool_results(&observation).is_empty());
    }

    #[test]
    fn child_exit_drops_pending_call_with_child_exited_reason() {
        let world = TestWorld::new();
        let (handler, gate, invocations, started) = blocking_handler(mind_scope());
        let mut session = world.open(SessionProfile::mind(), handler, RpcLimits::default());
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario(SessionProfile::mind());
        scenario["steps"] = json!([host_call_step(
            "call-exit",
            "tc-exit",
            "read_guidance",
            json!({}),
        )]);
        scenario["onCommand"] = json!({
            "emit_crash": [{"op": "crash", "code": 9}],
        });
        write_scenario(&session, &scenario);

        pump_host_frames(&mut session);
        assert_eq!(wait_started(&started, 1), vec!["call-exit".to_string()]);
        session
            .connection()
            .expect("connection")
            .send_command("emit_crash", json!({}))
            .expect("trigger crash");
        assert!(matches!(
            session.next_event(EVENT_TIMEOUT),
            Ok(SessionEvent::SessionStatus(_))
        ));
        assert!(matches!(
            session.next_event(EVENT_TIMEOUT),
            Err(SessionEventError::Rpc(
                tessik_agent::rpc::error::RpcFailure::ProcessExited { code: Some(9) }
            ))
        ));
        assert_eq!(session.pending_host_tool_calls(), 0);
        assert_eq!(
            session.take_host_tool_failures(),
            vec![HostToolFailure::Cancelled {
                reason: HostToolCancel::ChildExited,
            }]
        );

        gate.release();
        assert_eq!(invocations.load(Ordering::SeqCst), 1);
        let observation = try_read_observation(&obs_path).expect("observation readable");
        assert!(host_tool_results(&observation).is_empty());
    }

    #[test]
    fn malformed_calls_unknown_cancel_and_updates_are_safe_and_do_not_leak_payloads() {
        let world = TestWorld::new();
        let (handler, calls, invocations) = RecordingHandler::new(mind_scope());
        let mut session = world.open(
            SessionProfile::mind(),
            Arc::new(handler),
            RpcLimits::default(),
        );
        let transcript = session.prepared().paths().transcript_path.clone();
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario(SessionProfile::mind());
        scenario["steps"] = json!([
            emit(json!({
                "type": "host_tool_call",
                "id": "bad-missing-tool",
                "arguments": {},
            })),
            emit(json!({
                "type": "host_tool_call",
                "toolCallId": "tc-no-id",
                "toolName": "read_guidance",
                "arguments": {},
            })),
            emit(json!({
                "type": "host_tool_call",
                "id": 42,
                "toolName": "read_guidance",
                "arguments": {},
            })),
            emit(json!({
                "type": "host_tool_call",
                "id": "",
                "toolName": "read_guidance",
                "arguments": {},
            })),
            emit(json!({
                "type": "host_tool_call",
                "id": "bad-args",
                "toolName": "read_guidance",
            })),
            emit(json!({
                "type": "host_tool_call",
                "id": "bad-toolcallid",
                "toolCallId": 99,
                "toolName": "read_guidance",
                "arguments": {},
            })),
            emit(json!({
                "type": "host_tool_call",
                "id": "extra-fields",
                "toolCallId": "tc-extra",
                "toolName": "read_guidance",
                "arguments": null,
                "futureField": {"ignored": true},
            })),
            emit(json!({
                "type": "host_tool_update",
                "id": "extra-fields",
                "toolCallId": "tc-extra",
                "content": [{"type": "text", "text": "HOST-TOOL-UPDATE-SENTINEL-NEVER-LEAK"}],
                "raw": "HOST-TOOL-UPDATE-RAW-NEVER-LEAK",
            })),
            emit(json!({
                "type": "host_tool_cancel",
                "id": "unknown-call",
                "toolCallId": "unknown-tool-call",
            })),
            emit(json!({
                "type": "notice",
                "level": "info",
                "message": "after-host-frames",
            })),
        ]);
        write_scenario(&session, &scenario);

        assert!(matches!(
            session.next_event(EVENT_TIMEOUT),
            Ok(SessionEvent::Notice(_))
        ));
        let observation = wait_for_observation(&obs_path, |observation| {
            host_tool_results(observation).len() == 4
        });
        let results = host_tool_results(&observation);
        assert_eq!(
            result_ids(results),
            BTreeSet::from([
                "bad-missing-tool".to_string(),
                "bad-args".to_string(),
                "bad-toolcallid".to_string(),
                "extra-fields".to_string(),
            ])
        );
        for id in ["bad-missing-tool", "bad-args", "bad-toolcallid"] {
            let result = result_by_id(results, id);
            assert_single_text_block(result);
            assert_eq!(result["isError"], true);
            assert_eq!(result_json(result)["code"], "invalid_call");
        }
        let extra = result_by_id(results, "extra-fields");
        assert_single_text_block(extra);
        assert_eq!(extra["toolCallId"], "tc-extra");
        assert!(extra.get("isError").is_none());
        assert_eq!(result_json(extra)["arguments"], Value::Null);

        assert_eq!(invocations.load(Ordering::SeqCst), 1);
        assert_eq!(calls.lock().expect("calls lock").len(), 1);
        assert_eq!(session.pending_host_tool_calls(), 0);
        let failures = session.take_host_tool_failures();
        assert_eq!(failures.len(), 6);
        assert!(
            failures
                .iter()
                .all(|failure| matches!(failure, HostToolFailure::InvalidCall))
        );
        let transcript_text = fs::read_to_string(&transcript).unwrap_or_default();
        assert!(!transcript_text.contains("HOST-TOOL-UPDATE"));
        let observation_text = serde_json::to_string(&observation).expect("observation text");
        assert!(!observation_text.contains("HOST-TOOL-UPDATE"));
        session.dispose();
    }

    #[test]
    fn secrets_are_redacted_from_results_and_failures_never_leak_payloads() {
        struct SecretHandler {
            scope: HostToolScope,
        }

        impl HostToolHandler for SecretHandler {
            fn scope(&self) -> &HostToolScope {
                &self.scope
            }

            fn handle(&self, call: &HostToolCall) -> Result<Value, HostToolRefusal> {
                match call.tool_name.as_str() {
                    "read_guidance" => Ok(json!({
                        "secret": PROVIDER_SECRET,
                        "message": format!("token {PROVIDER_SECRET}"),
                    })),
                    "emit_card" => Err(HostToolRefusal::new(
                        "custom_refusal",
                        format!("leaked {PROVIDER_SECRET}"),
                    )),
                    "panic_tool" => panic!("handler panic"),
                    other => Err(HostToolRefusal::new("unknown_tool", other.to_string())),
                }
            }
        }

        let world = TestWorld::new();
        let mut session = world.open(
            SessionProfile::mind(),
            Arc::new(SecretHandler {
                scope: mind_scope(),
            }),
            RpcLimits::default(),
        );
        let obs_path = observation_path(&session);
        let mut scenario = base_scenario(SessionProfile::mind());
        scenario["steps"] = json!([
            host_call_step(
                "secret-success",
                "tc-secret-success",
                "read_guidance",
                json!({"body": ARGUMENT_SENTINEL}),
            ),
            host_call_step(
                "secret-refusal",
                "tc-secret-refusal",
                "emit_card",
                json!({"body": ARGUMENT_SENTINEL}),
            ),
            host_call_step(
                "secret-panic",
                "tc-secret-panic",
                "panic_tool",
                json!({"body": ARGUMENT_SENTINEL}),
            ),
        ]);
        scenario["onCommand"] = json!({
            "host_tool_result": [notice_step(RESULT_MARKER)],
        });
        write_scenario(&session, &scenario);

        collect_notices(&mut session, 3);
        let observation = wait_for_observation(&obs_path, |observation| {
            host_tool_results(observation).len() == 3
        });
        let results = host_tool_results(&observation);

        let success = result_by_id(results, "secret-success");
        assert_single_text_block(success);
        assert!(success.get("isError").is_none());
        assert!(result_text(success).contains(REDACTED));
        assert!(!result_text(success).contains(PROVIDER_SECRET));
        assert!(!result_text(success).contains(ARGUMENT_SENTINEL));

        let refusal = result_by_id(results, "secret-refusal");
        assert_single_text_block(refusal);
        assert_eq!(refusal["isError"], true);
        assert_eq!(result_json(refusal)["code"], "custom_refusal");
        assert!(result_text(refusal).contains(REDACTED));
        assert!(!result_text(refusal).contains(PROVIDER_SECRET));

        let panicked = result_by_id(results, "secret-panic");
        assert_single_text_block(panicked);
        assert_eq!(panicked["isError"], true);
        assert_eq!(result_json(panicked)["code"], "handler_panicked");
        assert!(!result_text(panicked).contains(PROVIDER_SECRET));
        assert!(!result_text(panicked).contains(ARGUMENT_SENTINEL));

        let failures = session.take_host_tool_failures();
        assert_eq!(
            failures,
            vec![
                HostToolFailure::Refused {
                    code: "custom_refusal".to_string(),
                },
                HostToolFailure::HandlerPanicked,
            ]
        );
        for failure in &failures {
            let rendered = format!("{failure} {failure:?}");
            assert!(!rendered.contains(PROVIDER_SECRET));
            assert!(!rendered.contains(ARGUMENT_SENTINEL));
        }
        let observation_text = serde_json::to_string(&observation).expect("observation text");
        assert!(!observation_text.contains(PROVIDER_SECRET));
        assert!(!observation_text.contains(ARGUMENT_SENTINEL));
        session.dispose();
    }

    #[test]
    fn handler_scope_kind_mismatch_is_refused_without_invoking_handler() {
        let cases = [
            (SessionProfile::mind(), drone_scope()),
            (SessionProfile::drone(), mind_scope()),
        ];
        for (profile, scope) in cases {
            let world = TestWorld::new();
            let (handler, _calls, invocations) = RecordingHandler::new(scope);
            let mut session = world.open(profile, Arc::new(handler), RpcLimits::default());
            let obs_path = observation_path(&session);
            let mut scenario = base_scenario(profile);
            scenario["steps"] = json!([host_call_step(
                "scope-mismatch",
                "tc-scope",
                "read_guidance",
                json!({}),
            )]);
            scenario["onCommand"] = json!({
                "host_tool_result": [notice_step(RESULT_MARKER)],
            });
            write_scenario(&session, &scenario);

            collect_notices(&mut session, 1);
            let observation = wait_for_observation(&obs_path, |observation| {
                host_tool_results(observation).len() == 1
            });
            let result = result_by_id(host_tool_results(&observation), "scope-mismatch");
            assert_single_text_block(result);
            assert_eq!(result["isError"], true);
            assert_eq!(result_json(result)["code"], "handler_scope_mismatch");
            assert_eq!(invocations.load(Ordering::SeqCst), 0);
            assert_eq!(
                session.take_host_tool_failures(),
                vec![HostToolFailure::Refused {
                    code: "handler_scope_mismatch".to_string(),
                }]
            );
            assert_eq!(session.pending_host_tool_calls(), 0);
            session.dispose();
        }
    }
}
