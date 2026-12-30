//! Integration tests for the runtime session-role registry and Hub role
//! override wiring (ADR 0005, TES-79).

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use tessik_agent::SessionTargetOutcome;
use tessik_contract::{
    ClearRoleOverride, Command, CommandRequest, EVENT_MODEL_ROLE_CHANGED, ModelRole, Provider,
    SetRoleOverride, ThinkingLevel,
};
use tessik_core::{MemoryKeychain, SessionTarget};
use tessik_hub::artifacts::ArtifactStore;
use tessik_hub::effects::{UnavailableHostEffectExecutor, UnavailableHostEffectHandler};
use tessik_hub::logging::HubLogger;
use tessik_hub::runtime::{RuntimeState, RuntimeUnavailable, RuntimeUnavailableReason};
use tessik_hub::server::{self, ServeParams};
use tessik_hub::session_roles::{
    RoleApplyError, RoleChangeOutcome, SessionRegistration, SessionRoleControl,
    SessionRoleRegistry, SessionRoleRegistryError,
};
use tessik_store::{EventsQuery, Store};

const TOKEN: &str = "session-role-loopback-token";

fn target(provider: Provider, model_id: &str, thinking_level: ThinkingLevel) -> SessionTarget {
    SessionTarget {
        provider,
        model_id: model_id.to_string(),
        thinking_level,
    }
}

fn mind_default() -> SessionTarget {
    target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::High)
}

fn drone_default() -> SessionTarget {
    target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::High)
}

fn special_default() -> SessionTarget {
    target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::High)
}

#[derive(Debug)]
struct FakeState {
    idle: bool,
    idle_checks: usize,
    applies: Vec<SessionTarget>,
    scripted: VecDeque<Result<SessionTargetOutcome, RoleApplyError>>,
    default_result: Result<SessionTargetOutcome, RoleApplyError>,
}

struct FakeControl {
    state: Mutex<FakeState>,
}

impl FakeControl {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FakeState {
                idle: true,
                idle_checks: 0,
                applies: Vec::new(),
                scripted: VecDeque::new(),
                default_result: Ok(SessionTargetOutcome::Applied),
            }),
        })
    }

    fn set_idle(&self, idle: bool) {
        self.state.lock().expect("lock fake state").idle = idle;
    }

    fn script(&self, result: Result<SessionTargetOutcome, RoleApplyError>) {
        self.state
            .lock()
            .expect("lock fake state")
            .scripted
            .push_back(result);
    }

    fn applies(&self) -> Vec<SessionTarget> {
        self.state.lock().expect("lock fake state").applies.clone()
    }

    fn idle_checks(&self) -> usize {
        self.state.lock().expect("lock fake state").idle_checks
    }
}

impl SessionRoleControl for FakeControl {
    fn is_idle(&self) -> bool {
        let mut state = self.state.lock().expect("lock fake state");
        state.idle_checks += 1;
        state.idle
    }

    fn apply_role_target(
        &self,
        target: &SessionTarget,
    ) -> Result<SessionTargetOutcome, RoleApplyError> {
        let mut state = self.state.lock().expect("lock fake state");
        state.applies.push(target.clone());
        state.scripted.pop_front().unwrap_or(state.default_result)
    }
}

fn register(
    registry: &SessionRoleRegistry,
    key: &str,
    role: ModelRole,
    current: SessionTarget,
    control: Arc<FakeControl>,
) {
    registry
        .register(
            SessionRegistration {
                session_key: key.to_string(),
                role,
                target: current,
            },
            control,
        )
        .expect("register session");
}

#[test]
fn register_validates_key_role_and_duplicates_and_unregister_prevents_notification() {
    let registry = SessionRoleRegistry::new();
    let control = FakeControl::new();

    for bad_key in ["", "bad\nkey", "\u{0000}", "tab\tkey"] {
        let error = registry
            .register(
                SessionRegistration {
                    session_key: bad_key.to_string(),
                    role: ModelRole::Mind,
                    target: mind_default(),
                },
                control.clone(),
            )
            .expect_err("invalid key refused");
        assert_eq!(error, SessionRoleRegistryError::InvalidSessionKey);
        assert!(!error.to_string().is_empty());
    }

    let sub_mind = registry
        .register(
            SessionRegistration {
                session_key: "sub-1".to_string(),
                role: ModelRole::SubMind,
                target: mind_default(),
            },
            control.clone(),
        )
        .expect_err("sub_mind refused");
    assert_eq!(sub_mind, SessionRoleRegistryError::SubMindHasNoSession);

    register(
        &registry,
        "mind-1",
        ModelRole::Mind,
        mind_default(),
        control.clone(),
    );
    let duplicate = registry
        .register(
            SessionRegistration {
                session_key: "mind-1".to_string(),
                role: ModelRole::Drone,
                target: drone_default(),
            },
            control.clone(),
        )
        .expect_err("duplicate key refused");
    assert_eq!(duplicate, SessionRoleRegistryError::DuplicateSession);

    assert!(registry.unregister("mind-1"));
    assert!(!registry.unregister("mind-1"));
    assert!(!registry.unregister("missing"));

    let desired = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    assert!(
        registry
            .on_role_changed(ModelRole::Mind, &desired)
            .is_empty()
    );
    assert!(control.applies().is_empty());
    assert!(registry.on_session_idle("mind-1").is_none());
}

#[test]
fn role_change_applies_only_matching_role_in_deterministic_key_order() {
    let registry = SessionRoleRegistry::new();
    let zeta_control = FakeControl::new();
    let alpha_control = FakeControl::new();
    let beta_control = FakeControl::new();
    let mid_control = FakeControl::new();

    register(
        &registry,
        "zeta",
        ModelRole::Mind,
        mind_default(),
        zeta_control.clone(),
    );
    register(
        &registry,
        "alpha",
        ModelRole::Mind,
        mind_default(),
        alpha_control.clone(),
    );
    register(
        &registry,
        "beta",
        ModelRole::Drone,
        drone_default(),
        beta_control.clone(),
    );
    register(
        &registry,
        "mid",
        ModelRole::SpecialCircumstances,
        special_default(),
        mid_control.clone(),
    );

    let desired = target(
        Provider::Deepseek,
        "deepseek-v4-flash",
        ThinkingLevel::Medium,
    );
    let results = registry.on_role_changed(ModelRole::Mind, &desired);
    let keys: Vec<&str> = results
        .iter()
        .map(|result| result.session_key.as_str())
        .collect();
    assert_eq!(keys, vec!["alpha", "zeta"]);
    assert!(results.iter().all(|result| result.role == ModelRole::Mind));
    assert!(
        results
            .iter()
            .all(|result| result.outcome == RoleChangeOutcome::Applied)
    );

    assert_eq!(alpha_control.applies(), vec![desired.clone()]);
    assert_eq!(zeta_control.applies(), vec![desired.clone()]);
    assert!(beta_control.applies().is_empty());
    assert!(mid_control.applies().is_empty());
}

#[test]
fn applied_and_respawned_outcomes_update_current_so_repeat_is_unchanged() {
    let registry = SessionRoleRegistry::new();
    let control = FakeControl::new();
    register(
        &registry,
        "mind-1",
        ModelRole::Mind,
        mind_default(),
        control.clone(),
    );

    let same_provider = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    let first = registry.on_role_changed(ModelRole::Mind, &same_provider);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].outcome, RoleChangeOutcome::Applied);
    assert_eq!(control.applies(), vec![same_provider.clone()]);

    let repeat = registry.on_role_changed(ModelRole::Mind, &same_provider);
    assert_eq!(repeat.len(), 1);
    assert_eq!(repeat[0].outcome, RoleChangeOutcome::Unchanged);
    assert_eq!(control.applies().len(), 1);

    control.script(Ok(SessionTargetOutcome::Respawned));
    let provider_change = target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::High);
    let respawned = registry.on_role_changed(ModelRole::Mind, &provider_change);
    assert_eq!(respawned.len(), 1);
    assert_eq!(respawned[0].outcome, RoleChangeOutcome::Respawned);
    assert_eq!(control.applies().len(), 2);

    let repeat_respawned = registry.on_role_changed(ModelRole::Mind, &provider_change);
    assert_eq!(repeat_respawned[0].outcome, RoleChangeOutcome::Unchanged);
    assert_eq!(control.applies().len(), 2);
    // NoChange never consults the control.
    assert_eq!(control.idle_checks(), 2);
}

#[test]
fn auth_missing_retains_pending_and_retries_at_idle_after_key_is_added() {
    let registry = SessionRoleRegistry::new();
    let control = FakeControl::new();
    control.script(Err(RoleApplyError::AuthMissing {
        provider: Provider::Zai,
    }));
    register(
        &registry,
        "mind-1",
        ModelRole::Mind,
        mind_default(),
        control.clone(),
    );

    let desired = target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::High);
    let results = registry.on_role_changed(ModelRole::Mind, &desired);
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0].outcome,
        RoleChangeOutcome::AuthMissing {
            provider: Provider::Zai
        }
    );
    assert!(!results[0].outcome.to_string().is_empty());
    assert_eq!(control.applies(), vec![desired.clone()]);

    // Current target stayed unchanged, so the retained pending target applies
    // once the control can succeed at the next idle boundary.
    let idle = registry
        .on_session_idle("mind-1")
        .expect("pending target retried at idle");
    assert_eq!(idle.outcome, RoleChangeOutcome::Applied);
    assert_eq!(control.applies(), vec![desired.clone(), desired]);
    assert!(registry.on_session_idle("mind-1").is_none());
}

#[test]
fn unavailable_returns_failed_and_unchanged_current_never_calls_control() {
    let registry = SessionRoleRegistry::new();
    let control = FakeControl::new();
    control.script(Err(RoleApplyError::Unavailable));
    register(
        &registry,
        "mind-1",
        ModelRole::Mind,
        mind_default(),
        control.clone(),
    );

    let desired = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    let results = registry.on_role_changed(ModelRole::Mind, &desired);
    assert_eq!(results[0].outcome, RoleChangeOutcome::Failed);
    assert!(registry.on_session_idle("mind-1").is_none());

    let current = registry.on_role_changed(ModelRole::Mind, &mind_default());
    assert_eq!(current[0].outcome, RoleChangeOutcome::Unchanged);
    assert_eq!(control.applies(), vec![desired]);

    let second_registry = SessionRoleRegistry::new();
    let second_control = FakeControl::new();
    register(
        &second_registry,
        "mind-2",
        ModelRole::Mind,
        mind_default(),
        second_control.clone(),
    );
    let no_change = second_registry.on_role_changed(ModelRole::Mind, &mind_default());
    assert_eq!(no_change[0].outcome, RoleChangeOutcome::Unchanged);
    assert!(second_control.applies().is_empty());
    assert_eq!(second_control.idle_checks(), 0);
}

#[test]
fn busy_apply_defers_retains_pending_and_later_idle_applies_once() {
    let registry = SessionRoleRegistry::new();
    let control = FakeControl::new();
    control.script(Err(RoleApplyError::Busy));
    control.script(Ok(SessionTargetOutcome::Applied));
    register(
        &registry,
        "mind-1",
        ModelRole::Mind,
        mind_default(),
        control.clone(),
    );

    let desired = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    let results = registry.on_role_changed(ModelRole::Mind, &desired);
    assert_eq!(results[0].outcome, RoleChangeOutcome::Deferred);
    assert_eq!(control.applies(), vec![desired.clone()]);

    let idle = registry
        .on_session_idle("mind-1")
        .expect("pending applied at idle");
    assert_eq!(idle.session_key, "mind-1");
    assert_eq!(idle.role, ModelRole::Mind);
    assert_eq!(idle.outcome, RoleChangeOutcome::Applied);
    assert_eq!(control.applies(), vec![desired.clone(), desired]);
    assert!(registry.on_session_idle("mind-1").is_none());
}

#[test]
fn non_idle_role_change_defers_without_calling_apply() {
    let registry = SessionRoleRegistry::new();
    let control = FakeControl::new();
    control.set_idle(false);
    register(
        &registry,
        "mind-1",
        ModelRole::Mind,
        mind_default(),
        control.clone(),
    );

    let desired = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    let results = registry.on_role_changed(ModelRole::Mind, &desired);
    assert_eq!(results[0].outcome, RoleChangeOutcome::Deferred);
    assert!(control.applies().is_empty());
    assert_eq!(control.idle_checks(), 1);

    control.set_idle(true);
    let idle = registry
        .on_session_idle("mind-1")
        .expect("deferred target applied at idle");
    assert_eq!(idle.outcome, RoleChangeOutcome::Applied);
    assert_eq!(control.applies(), vec![desired]);
    assert!(registry.on_session_idle("mind-1").is_none());
}

struct ReentrantControl {
    registry: Mutex<Option<Weak<SessionRoleRegistry>>>,
    applies: Mutex<usize>,
}

impl ReentrantControl {
    fn attach(&self, registry: &Arc<SessionRoleRegistry>) {
        *self.registry.lock().expect("lock registry ref") = Some(Arc::downgrade(registry));
    }
}

impl SessionRoleControl for ReentrantControl {
    fn is_idle(&self) -> bool {
        true
    }

    fn apply_role_target(
        &self,
        _target: &SessionTarget,
    ) -> Result<SessionTargetOutcome, RoleApplyError> {
        *self.applies.lock().expect("lock applies") += 1;
        let registry = self
            .registry
            .lock()
            .expect("lock registry ref")
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(registry) = registry {
            assert!(registry.unregister("reentrant"));
        }
        Ok(SessionTargetOutcome::Applied)
    }
}

#[test]
fn control_reentering_registry_does_not_deadlock_or_resurrect_entry() {
    let registry = Arc::new(SessionRoleRegistry::new());
    let control = Arc::new(ReentrantControl {
        registry: Mutex::new(None),
        applies: Mutex::new(0),
    });
    control.attach(&registry);
    registry
        .register(
            SessionRegistration {
                session_key: "reentrant".to_string(),
                role: ModelRole::Mind,
                target: mind_default(),
            },
            control.clone(),
        )
        .expect("register reentrant session");

    let desired = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    let results = registry.on_role_changed(ModelRole::Mind, &desired);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].outcome, RoleChangeOutcome::Applied);
    assert_eq!(*control.applies.lock().expect("lock applies"), 1);

    assert!(
        registry
            .on_role_changed(ModelRole::Mind, &desired)
            .is_empty()
    );
    assert!(registry.on_session_idle("reentrant").is_none());
}

struct SlowControl {
    applies: Mutex<Vec<SessionTarget>>,
    started_tx: mpsc::Sender<()>,
    release_rx: Mutex<mpsc::Receiver<()>>,
    block_once: AtomicBool,
}

impl SessionRoleControl for SlowControl {
    fn is_idle(&self) -> bool {
        true
    }

    fn apply_role_target(
        &self,
        target: &SessionTarget,
    ) -> Result<SessionTargetOutcome, RoleApplyError> {
        self.applies
            .lock()
            .expect("lock applies")
            .push(target.clone());
        if self.block_once.swap(false, Ordering::SeqCst) {
            let _ = self.started_tx.send(());
            let receiver = self.release_rx.lock().expect("lock release receiver");
            let _ = receiver.recv();
        }
        Ok(SessionTargetOutcome::Applied)
    }
}

#[test]
fn newer_role_change_during_apply_preserves_pending_and_is_not_overwritten() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let control = Arc::new(SlowControl {
        applies: Mutex::new(Vec::new()),
        started_tx,
        release_rx: Mutex::new(release_rx),
        block_once: AtomicBool::new(true),
    });
    let registry = Arc::new(SessionRoleRegistry::new());
    registry
        .register(
            SessionRegistration {
                session_key: "slow".to_string(),
                role: ModelRole::Mind,
                target: mind_default(),
            },
            control.clone(),
        )
        .expect("register slow session");

    let first_target = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    let second_target = target(
        Provider::Deepseek,
        "deepseek-v4-flash",
        ThinkingLevel::Medium,
    );
    let thread_registry = Arc::clone(&registry);
    let thread_target = first_target.clone();
    let first_handle = std::thread::spawn(move || {
        thread_registry.on_role_changed(ModelRole::Mind, &thread_target)
    });

    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("apply started");

    let newer = registry.on_role_changed(ModelRole::Mind, &second_target);
    assert_eq!(newer.len(), 1);
    assert_eq!(newer[0].outcome, RoleChangeOutcome::Deferred);
    assert_eq!(control.applies.lock().expect("lock applies").len(), 1);

    release_tx.send(()).expect("release apply");
    let first = first_handle.join().expect("join first role change");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].outcome, RoleChangeOutcome::Applied);

    let idle = registry
        .on_session_idle("slow")
        .expect("newer pending applied at next idle");
    assert_eq!(idle.outcome, RoleChangeOutcome::Applied);
    assert_eq!(
        *control.applies.lock().expect("lock applies"),
        vec![first_target, second_target]
    );
    assert!(registry.on_session_idle("slow").is_none());
}

#[test]
fn role_change_back_to_current_during_apply_is_preserved_and_applied_at_idle() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let control = Arc::new(SlowControl {
        applies: Mutex::new(Vec::new()),
        started_tx,
        release_rx: Mutex::new(release_rx),
        block_once: AtomicBool::new(true),
    });
    let registry = Arc::new(SessionRoleRegistry::new());
    let target_a = mind_default();
    let target_b = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    registry
        .register(
            SessionRegistration {
                session_key: "race".to_string(),
                role: ModelRole::Mind,
                target: target_a.clone(),
            },
            control.clone(),
        )
        .expect("register race session");

    let thread_registry = Arc::clone(&registry);
    let thread_target = target_b.clone();
    let apply_handle = std::thread::spawn(move || {
        thread_registry.on_role_changed(ModelRole::Mind, &thread_target)
    });
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("apply B started");

    let back_to_a = registry.on_role_changed(ModelRole::Mind, &target_a);
    assert_eq!(back_to_a.len(), 1);
    assert_eq!(back_to_a[0].outcome, RoleChangeOutcome::Deferred);
    assert_eq!(control.applies.lock().expect("lock applies").len(), 1);

    let idle_while_applying = registry
        .on_session_idle("race")
        .expect("idle while applying is deferred");
    assert_eq!(idle_while_applying.outcome, RoleChangeOutcome::Deferred);
    assert_eq!(control.applies.lock().expect("lock applies").len(), 1);

    release_tx.send(()).expect("release apply B");
    let applied_b = apply_handle.join().expect("join apply B");
    assert_eq!(applied_b.len(), 1);
    assert_eq!(applied_b[0].outcome, RoleChangeOutcome::Applied);
    assert_eq!(
        *control.applies.lock().expect("lock applies"),
        vec![target_b.clone()]
    );

    let idle = registry
        .on_session_idle("race")
        .expect("pending A applied at idle");
    assert_eq!(idle.outcome, RoleChangeOutcome::Applied);
    assert_eq!(
        *control.applies.lock().expect("lock applies"),
        vec![target_b, target_a.clone()]
    );
    assert!(registry.on_session_idle("race").is_none());
    let repeat = registry.on_role_changed(ModelRole::Mind, &target_a);
    assert_eq!(repeat[0].outcome, RoleChangeOutcome::Unchanged);
    assert_eq!(control.applies.lock().expect("lock applies").len(), 2);
}

#[test]
fn control_unchanged_outcome_does_not_mutate_current_target() {
    let registry = SessionRoleRegistry::new();
    let control = FakeControl::new();
    control.script(Ok(SessionTargetOutcome::Unchanged));
    register(
        &registry,
        "mind-1",
        ModelRole::Mind,
        mind_default(),
        control.clone(),
    );

    let desired = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    let results = registry.on_role_changed(ModelRole::Mind, &desired);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].outcome, RoleChangeOutcome::Unchanged);
    assert_eq!(control.applies(), vec![desired]);

    let current = registry.on_role_changed(ModelRole::Mind, &mind_default());
    assert_eq!(current[0].outcome, RoleChangeOutcome::Unchanged);
    assert_eq!(control.applies().len(), 1);
}

struct GateControl {
    idle_calls: Mutex<usize>,
    apply_calls: Mutex<usize>,
    applies: Mutex<Vec<SessionTarget>>,
    idle_started_tx: mpsc::Sender<()>,
    idle_release_rx: Mutex<mpsc::Receiver<()>>,
    apply_started_tx: mpsc::Sender<()>,
    apply_release_rx: Mutex<mpsc::Receiver<()>>,
}

impl SessionRoleControl for GateControl {
    fn is_idle(&self) -> bool {
        let call = {
            let mut calls = self.idle_calls.lock().expect("lock idle calls");
            let call = *calls;
            *calls += 1;
            call
        };
        if call == 0 {
            false
        } else if call == 1 {
            let _ = self.idle_started_tx.send(());
            let receiver = self.idle_release_rx.lock().expect("lock idle release rx");
            let _ = receiver.recv();
            true
        } else {
            true
        }
    }

    fn apply_role_target(
        &self,
        target: &SessionTarget,
    ) -> Result<SessionTargetOutcome, RoleApplyError> {
        let call = {
            let mut calls = self.apply_calls.lock().expect("lock apply calls");
            let call = *calls;
            *calls += 1;
            call
        };
        self.applies
            .lock()
            .expect("lock applies")
            .push(target.clone());
        if call == 0 {
            let _ = self.apply_started_tx.send(());
            let receiver = self.apply_release_rx.lock().expect("lock apply release rx");
            let _ = receiver.recv();
        }
        Ok(SessionTargetOutcome::Applied)
    }
}

#[test]
fn stale_idle_check_retains_concurrent_role_change_and_applies_it_later() {
    let (idle_started_tx, idle_started_rx) = mpsc::channel();
    let (idle_release_tx, idle_release_rx) = mpsc::channel();
    let (apply_started_tx, apply_started_rx) = mpsc::channel();
    let (apply_release_tx, apply_release_rx) = mpsc::channel();
    let control = Arc::new(GateControl {
        idle_calls: Mutex::new(0),
        apply_calls: Mutex::new(0),
        applies: Mutex::new(Vec::new()),
        idle_started_tx,
        idle_release_rx: Mutex::new(idle_release_rx),
        apply_started_tx,
        apply_release_rx: Mutex::new(apply_release_rx),
    });
    let registry = Arc::new(SessionRoleRegistry::new());
    let target_a = mind_default();
    let target_c = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    let target_b = target(
        Provider::Deepseek,
        "deepseek-v4-flash",
        ThinkingLevel::Medium,
    );
    registry
        .register(
            SessionRegistration {
                session_key: "stale".to_string(),
                role: ModelRole::Mind,
                target: target_a,
            },
            control.clone(),
        )
        .expect("register stale session");

    // First idle check reports busy so C is retained as pending.
    let deferred_c = registry.on_role_changed(ModelRole::Mind, &target_c);
    assert_eq!(deferred_c.len(), 1);
    assert_eq!(deferred_c[0].outcome, RoleChangeOutcome::Deferred);
    assert!(control.applies.lock().expect("lock applies").is_empty());

    // B starts its role change and blocks inside the idle check.
    let b_registry = Arc::clone(&registry);
    let b_target = target_b.clone();
    let b_handle =
        std::thread::spawn(move || b_registry.on_role_changed(ModelRole::Mind, &b_target));
    idle_started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("B idle check started");

    // The idle boundary starts applying C and blocks inside apply.
    let c_registry = Arc::clone(&registry);
    let c_handle = std::thread::spawn(move || c_registry.on_session_idle("stale"));
    apply_started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("C apply started");

    // B reloads the bumped version during its idle check and must retain B.
    idle_release_tx.send(()).expect("release B idle check");
    let b_result = b_handle.join().expect("join B role change");
    assert_eq!(b_result.len(), 1);
    assert_eq!(b_result[0].outcome, RoleChangeOutcome::Deferred);
    assert_eq!(control.applies.lock().expect("lock applies").len(), 1);

    apply_release_tx.send(()).expect("release C apply");
    let c_result = c_handle
        .join()
        .expect("join C idle apply")
        .expect("C idle result");
    assert_eq!(c_result.outcome, RoleChangeOutcome::Applied);
    assert_eq!(
        *control.applies.lock().expect("lock applies"),
        vec![target_c.clone()]
    );

    let idle = registry
        .on_session_idle("stale")
        .expect("pending B applied after C");
    assert_eq!(idle.outcome, RoleChangeOutcome::Applied);
    assert_eq!(
        *control.applies.lock().expect("lock applies"),
        vec![target_c, target_b.clone()]
    );
    assert!(registry.on_session_idle("stale").is_none());
    let repeat = registry.on_role_changed(ModelRole::Mind, &target_b);
    assert_eq!(repeat[0].outcome, RoleChangeOutcome::Unchanged);
}

// --- In-process Hub command wiring tests ---

struct TestServer {
    port: u16,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl TestServer {
    async fn stop(mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
            let _ = handle.await;
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
    }
}

async fn start_hub(directory: &TempDir, registry: Arc<SessionRoleRegistry>) -> (TestServer, Store) {
    let home: PathBuf = directory.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    let logger = Arc::new(HubLogger::open(&home).expect("open test logger"));
    let artifacts = ArtifactStore::new(&home, store.clone());
    let (listener, port) = server::bind_loopback(0).await.expect("bind loopback");
    let params = ServeParams {
        port,
        hub_name: "Tessik".to_string(),
        token: TOKEN.to_string(),
        dev_origin: None,
        store: store.clone(),
        home: home.clone(),
        artifacts,
        logger,
        effect_handler: Arc::new(UnavailableHostEffectHandler),
        effect_executor: Arc::new(UnavailableHostEffectExecutor),
        runtime: RuntimeState::Unavailable(RuntimeUnavailable {
            reason: RuntimeUnavailableReason::HubExecutableUnavailable,
        }),
        keychain: Arc::new(MemoryKeychain::new()),
        provider_keys: Arc::new(tessik_hub::provider_keys::HttpsVerificationTransport::new()),
        session_roles: registry,
        turn_retry_control: None,
    };
    let handle = tokio::spawn(async move {
        if let Err(error) = server::serve(listener, params, std::future::pending::<()>()).await {
            panic!("test hub serve failed: {error}");
        }
    });
    (
        TestServer {
            port,
            handle: Some(handle),
        },
        store,
    )
}

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

fn http_request(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect hub");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .expect("write timeout");
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    if let Some(token) = token {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if let Some(body) = body {
        request.push_str("Content-Type: application/json\r\n");
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .expect("write request headers");
    if let Some(body) = body {
        stream
            .write_all(body.as_bytes())
            .expect("write request body");
    }
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response header terminator");
    let headers = std::str::from_utf8(&raw[..split]).expect("utf8 headers");
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("status code");
    let mut body = raw[split + 4..].to_vec();
    if let Some(length) = headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())
            .flatten()
    }) {
        body.truncate(length);
    }
    HttpResponse { status, body }
}

fn post_command(port: u16, command_id: &str, command: Command) -> HttpResponse {
    let body = serde_json::to_string(&CommandRequest {
        command_id: command_id.to_string(),
        command,
    })
    .expect("serialize command request");
    http_request(port, "POST", "/api/commands", Some(TOKEN), Some(&body))
}

fn get_json(port: u16, path: &str) -> Value {
    let response = http_request(port, "GET", path, Some(TOKEN), None);
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    serde_json::from_slice(&response.body).expect("response JSON")
}

fn event_types(store: &Store) -> Vec<String> {
    store
        .events(&EventsQuery {
            limit: 50,
            ..EventsQuery::default()
        })
        .expect("events")
        .into_iter()
        .map(|event| event.event_type)
        .collect()
}

fn role_change_logs(directory: &TempDir) -> Vec<Value> {
    let path = directory.path().join("home/logs/hub.log");
    let text = std::fs::read_to_string(&path).expect("read hub log");
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|value| value["event"] == json!("session_role_change"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn role_override_commands_notify_matching_sessions_and_persist_snapshot() {
    let directory = TempDir::new().expect("tempdir");
    let registry = Arc::new(SessionRoleRegistry::new());
    let mind_control = FakeControl::new();
    let drone_control = FakeControl::new();
    let special_control = FakeControl::new();

    mind_control.script(Err(RoleApplyError::AuthMissing {
        provider: Provider::Zai,
    }));
    mind_control.script(Ok(SessionTargetOutcome::Applied));
    mind_control.script(Err(RoleApplyError::Unavailable));

    register(
        &registry,
        "mind-session",
        ModelRole::Mind,
        mind_default(),
        mind_control.clone(),
    );
    register(
        &registry,
        "drone-session",
        ModelRole::Drone,
        drone_default(),
        drone_control.clone(),
    );
    register(
        &registry,
        "special-session",
        ModelRole::SpecialCircumstances,
        special_default(),
        special_control.clone(),
    );

    let (server, store) = start_hub(&directory, Arc::clone(&registry)).await;

    let set_response = post_command(
        server.port,
        "cmd-set-mind",
        Command::SetRoleOverride(SetRoleOverride {
            role: "mind".to_string(),
            provider: "zai".to_string(),
            model_id: None,
            thinking_level: Some("low".to_string()),
        }),
    );
    assert_eq!(
        set_response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&set_response.body)
    );
    let set_json: Value = serde_json::from_slice(&set_response.body).expect("set response JSON");
    assert_eq!(set_json["result"]["type"], json!("role_override_set"));

    let expected_override = target(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Low);
    assert_eq!(mind_control.applies(), vec![expected_override.clone()]);
    assert!(drone_control.applies().is_empty());
    assert!(special_control.applies().is_empty());

    let snapshot = get_json(server.port, "/api/snapshot");
    assert_eq!(
        snapshot["settings"]["modelRoleOverrides"]["mind"],
        json!({
            "provider": "zai",
            "modelId": "glm-5.3-flashx",
            "thinkingLevel": "low",
        })
    );
    assert_eq!(
        snapshot["settings"]["modelRoles"]["mind"],
        json!({
            "provider": "zai",
            "modelId": "glm-5.3-flashx",
            "thinkingLevel": "low",
        })
    );
    assert_eq!(snapshot["sessions"], json!([]));
    assert_eq!(
        event_types(&store),
        vec![EVENT_MODEL_ROLE_CHANGED.to_string()]
    );
    let logs = role_change_logs(&directory);
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0]["level"], json!("warn"));
    assert_eq!(logs[0]["role"], json!("mind"));
    assert_eq!(logs[0]["sessionKey"], json!("mind-session"));
    assert_eq!(logs[0]["outcome"], json!("auth_missing"));
    assert_eq!(logs[0]["provider"], json!("zai"));
    assert!(logs[0].get("modelId").is_none());

    // A later set of the same override can now apply (same current target is
    // still the default because auth_missing never switched providers).
    let applied_response = post_command(
        server.port,
        "cmd-set-mind-2",
        Command::SetRoleOverride(SetRoleOverride {
            role: "mind".to_string(),
            provider: "zai".to_string(),
            model_id: None,
            thinking_level: Some("low".to_string()),
        }),
    );
    assert_eq!(
        applied_response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&applied_response.body)
    );
    assert_eq!(
        mind_control.applies(),
        vec![expected_override.clone(), expected_override.clone()]
    );
    assert_eq!(
        event_types(&store),
        vec![
            EVENT_MODEL_ROLE_CHANGED.to_string(),
            EVENT_MODEL_ROLE_CHANGED.to_string(),
        ]
    );
    let logs = role_change_logs(&directory);
    assert_eq!(logs.len(), 2);
    assert_eq!(logs[1]["level"], json!("info"));
    assert_eq!(logs[1]["role"], json!("mind"));
    assert_eq!(logs[1]["sessionKey"], json!("mind-session"));
    assert_eq!(logs[1]["outcome"], json!("applied"));
    assert!(logs[1].get("provider").is_none());

    let clear_response = post_command(
        server.port,
        "cmd-clear-mind",
        Command::ClearRoleOverride(ClearRoleOverride {
            role: "mind".to_string(),
        }),
    );
    assert_eq!(
        clear_response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&clear_response.body)
    );
    let clear_json: Value =
        serde_json::from_slice(&clear_response.body).expect("clear response JSON");
    assert_eq!(clear_json["result"]["type"], json!("role_override_cleared"));

    assert_eq!(
        mind_control.applies(),
        vec![expected_override.clone(), expected_override, mind_default()]
    );
    assert!(drone_control.applies().is_empty());
    assert!(special_control.applies().is_empty());

    let cleared_snapshot = get_json(server.port, "/api/snapshot");
    assert!(
        cleared_snapshot["settings"]["modelRoleOverrides"]
            .get("mind")
            .is_none()
    );
    assert_eq!(
        cleared_snapshot["settings"]["modelRoles"]["mind"],
        json!({
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash",
            "thinkingLevel": "high",
        })
    );
    assert_eq!(cleared_snapshot["sessions"], json!([]));
    assert_eq!(
        event_types(&store),
        vec![
            EVENT_MODEL_ROLE_CHANGED.to_string(),
            EVENT_MODEL_ROLE_CHANGED.to_string(),
            EVENT_MODEL_ROLE_CHANGED.to_string(),
        ]
    );
    let logs = role_change_logs(&directory);
    assert_eq!(logs.len(), 3);
    assert_eq!(logs[2]["level"], json!("warn"));
    assert_eq!(logs[2]["role"], json!("mind"));
    assert_eq!(logs[2]["sessionKey"], json!("mind-session"));
    assert_eq!(logs[2]["outcome"], json!("failed"));
    assert!(logs[2].get("provider").is_none());

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_session_defers_command_until_idle_boundary() {
    let directory = TempDir::new().expect("tempdir");
    let registry = Arc::new(SessionRoleRegistry::new());
    let control = FakeControl::new();
    control.set_idle(false);
    register(
        &registry,
        "mind-session",
        ModelRole::Mind,
        mind_default(),
        control.clone(),
    );

    let (server, _store) = start_hub(&directory, Arc::clone(&registry)).await;

    let response = post_command(
        server.port,
        "cmd-set-mind",
        Command::SetRoleOverride(SetRoleOverride {
            role: "mind".to_string(),
            provider: "deepseek".to_string(),
            model_id: Some("deepseek-v4-flash".to_string()),
            thinking_level: Some("low".to_string()),
        }),
    );
    assert_eq!(
        response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&response.body)
    );
    assert!(control.applies().is_empty());

    control.set_idle(true);
    let idle = registry
        .on_session_idle("mind-session")
        .expect("deferred pending applies at idle");
    assert_eq!(idle.outcome, RoleChangeOutcome::Applied);
    assert_eq!(
        control.applies(),
        vec![target(
            Provider::Deepseek,
            "deepseek-v4-flash",
            ThinkingLevel::Low
        )]
    );
    assert!(registry.on_session_idle("mind-session").is_none());

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replayed_set_override_while_busy_does_not_clear_newer_pending_target() {
    let directory = TempDir::new().expect("tempdir");
    let registry = Arc::new(SessionRoleRegistry::new());
    let control = FakeControl::new();
    control.set_idle(false);
    let target_a = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    let target_b = target(
        Provider::Deepseek,
        "deepseek-v4-flash",
        ThinkingLevel::Medium,
    );
    register(
        &registry,
        "mind-session",
        ModelRole::Mind,
        target_a.clone(),
        control.clone(),
    );

    let (server, store) = start_hub(&directory, Arc::clone(&registry)).await;

    let set_a = SetRoleOverride {
        role: "mind".to_string(),
        provider: "deepseek".to_string(),
        model_id: Some("deepseek-v4-flash".to_string()),
        thinking_level: Some("low".to_string()),
    };
    let first_response = post_command(
        server.port,
        "cmd-replay-set",
        Command::SetRoleOverride(set_a.clone()),
    );
    assert_eq!(
        first_response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&first_response.body)
    );
    let first_json: Value =
        serde_json::from_slice(&first_response.body).expect("first response JSON");

    let second_response = post_command(
        server.port,
        "cmd-newer-set",
        Command::SetRoleOverride(SetRoleOverride {
            role: "mind".to_string(),
            provider: "deepseek".to_string(),
            model_id: Some("deepseek-v4-flash".to_string()),
            thinking_level: Some("medium".to_string()),
        }),
    );
    assert_eq!(
        second_response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&second_response.body)
    );
    assert!(control.applies().is_empty());
    assert_eq!(event_types(&store).len(), 2);
    assert_eq!(role_change_logs(&directory).len(), 2);

    let replay_response = post_command(
        server.port,
        "cmd-replay-set",
        Command::SetRoleOverride(set_a),
    );
    assert_eq!(
        replay_response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&replay_response.body)
    );
    let replay_json: Value =
        serde_json::from_slice(&replay_response.body).expect("replay response JSON");
    assert_eq!(replay_json, first_json);
    assert_eq!(event_types(&store).len(), 2);
    assert_eq!(role_change_logs(&directory).len(), 2);
    assert!(control.applies().is_empty());

    let snapshot = get_json(server.port, "/api/snapshot");
    assert_eq!(
        snapshot["settings"]["modelRoleOverrides"]["mind"]["thinkingLevel"],
        json!("medium")
    );

    control.set_idle(true);
    let idle = registry
        .on_session_idle("mind-session")
        .expect("newer pending target survives replay");
    assert_eq!(idle.outcome, RoleChangeOutcome::Applied);
    assert_eq!(control.applies(), vec![target_b]);
    assert!(registry.on_session_idle("mind-session").is_none());

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replayed_clear_does_not_push_default_after_newer_set() {
    let directory = TempDir::new().expect("tempdir");
    let registry = Arc::new(SessionRoleRegistry::new());
    let control = FakeControl::new();
    register(
        &registry,
        "mind-session",
        ModelRole::Mind,
        mind_default(),
        control.clone(),
    );

    let (server, store) = start_hub(&directory, Arc::clone(&registry)).await;

    let target_b = target(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::Low);
    let set_b = SetRoleOverride {
        role: "mind".to_string(),
        provider: "deepseek".to_string(),
        model_id: Some("deepseek-v4-flash".to_string()),
        thinking_level: Some("low".to_string()),
    };

    let set_response = post_command(
        server.port,
        "cmd-set-b",
        Command::SetRoleOverride(set_b.clone()),
    );
    assert_eq!(set_response.status, 200);
    let clear_response = post_command(
        server.port,
        "cmd-clear-mind",
        Command::ClearRoleOverride(ClearRoleOverride {
            role: "mind".to_string(),
        }),
    );
    assert_eq!(clear_response.status, 200);
    let clear_json: Value =
        serde_json::from_slice(&clear_response.body).expect("clear response JSON");
    let set_again_response =
        post_command(server.port, "cmd-set-b-2", Command::SetRoleOverride(set_b));
    assert_eq!(set_again_response.status, 200);

    assert_eq!(
        control.applies(),
        vec![target_b.clone(), mind_default(), target_b.clone()]
    );
    assert_eq!(event_types(&store).len(), 3);
    assert_eq!(role_change_logs(&directory).len(), 3);

    let replay_response = post_command(
        server.port,
        "cmd-clear-mind",
        Command::ClearRoleOverride(ClearRoleOverride {
            role: "mind".to_string(),
        }),
    );
    assert_eq!(
        replay_response.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&replay_response.body)
    );
    let replay_json: Value =
        serde_json::from_slice(&replay_response.body).expect("replay clear JSON");
    assert_eq!(replay_json["result"], clear_json["result"]);
    assert_eq!(control.applies().len(), 3);
    assert_eq!(event_types(&store).len(), 3);
    assert_eq!(role_change_logs(&directory).len(), 3);

    let snapshot = get_json(server.port, "/api/snapshot");
    assert_eq!(
        snapshot["settings"]["modelRoleOverrides"]["mind"]["thinkingLevel"],
        json!("low")
    );
    let repeat = registry.on_role_changed(ModelRole::Mind, &target_b);
    assert_eq!(repeat[0].outcome, RoleChangeOutcome::Unchanged);
    assert_eq!(control.applies().len(), 3);

    server.stop().await;
}
