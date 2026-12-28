//! Caller-driven OMP Session lifecycle coordinator (ADR 0004, 0008).
//!
//! The coordinator owns prepared [`Session`] handles and applies explicit
//! lifecycle transitions without ever spawning a child on a status,
//! interruption, or startup transition. Only a caller-issued prompt or
//! dispatch reaches the Session lazy-spawn gate. Mind children persist across
//! non-terminal states with no idle reaping and are disposed on terminal
//! state, Hub shutdown, or replacement after a crash; Drone children are
//! disposed when the Drone leaves the running/idle set, when its Task ends,
//! and on shutdown.

use std::collections::BTreeMap;
use std::fmt;

use tessik_core::SessionTarget;

use crate::launch::SessionLiveness;
use crate::rpc::connection::RpcConnection;
use crate::rpc::{DisposeOptions, DisposeOutcome};
use crate::session::{Session, SessionCommandError, SessionTargetOutcome};

pub use crate::rpc::limits::HUB_SHUTDOWN_WINDOW;

/// Minimal caller-reported liveness state for a Session's owning agent.
///
/// This is liveness vocabulary only, not the TES-14 persisted Drone status
/// set. `Running` and `Idle` keep a Drone child alive. `Interrupted` disposes
/// any live Drone child, while a Mind child persists for the Hub lifetime.
/// `Terminal` disposes every live child, including a Mind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleState {
    /// The agent is running a turn.
    Running,
    /// The agent is idle between turns.
    Idle,
    /// The agent was interrupted or reconciled stale at startup; resumable,
    /// and no live Drone child may remain.
    Interrupted,
    /// The agent reached a terminal state; no child may remain alive or spawn.
    Terminal,
}

/// Typed failure from a [`LifecycleRegistry`] transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleError {
    /// The logical session key is empty or contains control characters.
    InvalidKey,
    /// The Task id is empty or contains control characters.
    InvalidTaskId,
    /// The logical session key is already registered.
    DuplicateSession,
    /// No registered Session has this logical key.
    UnknownSession,
    /// The transition requires a Mind Session but the key names a Drone.
    NotAMind,
    /// The transition requires a Drone Session but the key names a Mind.
    NotADrone,
    /// The target Session is terminal and cannot start another turn.
    SessionEnded,
    /// The Session command surface rejected the request.
    Command(SessionCommandError),
}

impl fmt::Display for LifecycleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey => formatter.write_str("invalid lifecycle session key"),
            Self::InvalidTaskId => formatter.write_str("invalid lifecycle task id"),
            Self::DuplicateSession => formatter.write_str("session key is already registered"),
            Self::UnknownSession => formatter.write_str("session key is not registered"),
            Self::NotAMind => formatter.write_str("session is not a Mind session"),
            Self::NotADrone => formatter.write_str("session is not a Drone session"),
            Self::SessionEnded => formatter.write_str("session is terminal"),
            Self::Command(error) => write!(formatter, "session command failed: {error}"),
        }
    }
}

impl std::error::Error for LifecycleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Command(error) => Some(error),
            _ => None,
        }
    }
}

impl From<SessionCommandError> for LifecycleError {
    fn from(error: SessionCommandError) -> Self {
        Self::Command(error)
    }
}

/// Payload-free warning for one child whose shutdown disposal reported a
/// leftover process or unconfirmed exit. Carries only the logical session key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverWarning {
    /// Logical key of the Session whose child reported the warning.
    pub session_key: String,
}

impl fmt::Display for LeftoverWarning {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "session `{}` reported leftover processes during disposal",
            self.session_key
        )
    }
}

/// Aggregated outcome of Hub shutdown child disposal (ADR 0004).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShutdownReport {
    /// Live children that shutdown attempted to dispose concurrently.
    pub children: usize,
    /// Children whose disposal confirmed exit.
    pub exited: usize,
    /// One payload-free warning per child that reported leftover processes.
    pub leftover_warnings: Vec<LeftoverWarning>,
}

struct SessionEntry<'a> {
    session: Session<'a>,
    task_id: Option<String>,
    ended: bool,
}

/// Registry that owns Sessions and applies caller-driven OMP lifecycle
/// transitions (ADR 0004, 0008).
pub struct LifecycleRegistry<'a> {
    entries: BTreeMap<String, SessionEntry<'a>>,
}

impl Default for LifecycleRegistry<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> LifecycleRegistry<'a> {
    /// Construct an empty registry.
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Register an unspawned Mind Session under a logical key.
    pub fn register_mind(
        &mut self,
        key: impl Into<String>,
        session: Session<'a>,
    ) -> Result<(), LifecycleError> {
        let key = validate_identifier(key.into(), LifecycleError::InvalidKey)?;
        if !session.prepared().profile().is_mind() {
            return Err(LifecycleError::NotAMind);
        }
        insert_entry(
            &mut self.entries,
            key,
            SessionEntry {
                session,
                task_id: None,
                ended: false,
            },
        )
    }

    /// Register an unspawned Drone Session under a logical key, associated
    /// with the Task whose end disposes it.
    pub fn register_drone(
        &mut self,
        key: impl Into<String>,
        task_id: impl Into<String>,
        session: Session<'a>,
    ) -> Result<(), LifecycleError> {
        let key = validate_identifier(key.into(), LifecycleError::InvalidKey)?;
        let task_id = validate_identifier(task_id.into(), LifecycleError::InvalidTaskId)?;
        if !session.prepared().profile().is_drone() {
            return Err(LifecycleError::NotADrone);
        }
        insert_entry(
            &mut self.entries,
            key,
            SessionEntry {
                session,
                task_id: Some(task_id),
                ended: false,
            },
        )
    }

    /// Whether the registered Session currently holds a live child connection.
    ///
    /// Lookup never spawns.
    pub fn is_spawned(&self, key: &str) -> bool {
        self.entries
            .get(key)
            .is_some_and(|entry| entry.session.is_spawned())
    }

    /// Borrow one registered Session without mutating or spawning it.
    pub fn session(&self, key: &str) -> Option<&Session<'a>> {
        self.entries.get(key).map(|entry| &entry.session)
    }

    /// Send a prompt through a Mind Session's lazy-spawn gate.
    ///
    /// This is the only Mind path that may spawn a child: the Session's
    /// existing `prompt` validates the message first and then spawns lazily
    /// on the first turn. Drone Sessions refuse prompt with
    /// [`LifecycleError::NotAMind`] before any spawn. A registered terminal
    /// Session refuses with [`LifecycleError::SessionEnded`] without spawning.
    pub fn prompt(&mut self, key: &str, message: &str) -> Result<(), LifecycleError> {
        let entry = self
            .entries
            .get_mut(key)
            .ok_or(LifecycleError::UnknownSession)?;
        if !entry.session.prepared().profile().is_mind() {
            return Err(LifecycleError::NotAMind);
        }
        if entry.ended {
            return Err(LifecycleError::SessionEnded);
        }
        entry.session.prompt(message)?;
        Ok(())
    }

    /// Dispatch the first Drone turn through the same lazy-spawn gate.
    ///
    /// A Drone Session starts its OMP child only when this first dispatch
    /// prompt is submitted. Mind Sessions refuse dispatch with
    /// [`LifecycleError::NotADrone`] before any spawn, and a registered
    /// terminal Session refuses with [`LifecycleError::SessionEnded`].
    pub fn dispatch(&mut self, key: &str, message: &str) -> Result<(), LifecycleError> {
        let entry = self
            .entries
            .get_mut(key)
            .ok_or(LifecycleError::UnknownSession)?;
        if !entry.session.prepared().profile().is_drone() {
            return Err(LifecycleError::NotADrone);
        }
        if entry.ended {
            return Err(LifecycleError::SessionEnded);
        }
        entry.session.prompt(message)?;
        Ok(())
    }

    /// Apply a resolved model-role target to the registered Session.
    ///
    /// Unknown keys return [`LifecycleError::UnknownSession`] and terminal
    /// Sessions return [`LifecycleError::SessionEnded`] before any target
    /// resolution or spawn. The Session owns the same-provider RPC and
    /// provider-change respawn behavior documented on
    /// [`Session::apply_role_target`].
    pub fn apply_role_target(
        &mut self,
        key: &str,
        target: &SessionTarget,
    ) -> Result<SessionTargetOutcome, LifecycleError> {
        let entry = self
            .entries
            .get_mut(key)
            .ok_or(LifecycleError::UnknownSession)?;
        if entry.ended {
            return Err(LifecycleError::SessionEnded);
        }
        let outcome = entry.session.apply_role_target(target)?;
        Ok(outcome)
    }

    /// Apply a caller-reported liveness state.
    ///
    /// Status, interruption, and startup transitions never spawn a child.
    /// Mind children persist for the Hub lifetime, so non-terminal states leave
    /// them untouched. Drone children are disposed with bounded graceful
    /// disposal when leaving the running/idle set (`Interrupted`/`Terminal`).
    /// `Terminal` disposes every live child, including a Mind, and refuses
    /// future transitions, prompts, and dispatches.
    pub fn apply_state(
        &mut self,
        key: &str,
        state: LifecycleState,
    ) -> Result<Option<DisposeOutcome>, LifecycleError> {
        let entry = self
            .entries
            .get_mut(key)
            .ok_or(LifecycleError::UnknownSession)?;
        if entry.ended {
            return Err(LifecycleError::SessionEnded);
        }
        Ok(apply_state_to_entry(entry, state))
    }

    /// Dispose every Drone Session belonging to `task_id` when its Task ends.
    ///
    /// Matching Drones become terminal so later prompts or dispatches refuse;
    /// live children are disposed with bounded graceful teardown and returned
    /// keyed by logical session key. Mind Sessions and other Tasks' Drones are
    /// left untouched, and this never spawns.
    pub fn end_task(&mut self, task_id: &str) -> BTreeMap<String, DisposeOutcome> {
        let mut outcomes = BTreeMap::new();
        for (key, entry) in &mut self.entries {
            if entry.session.prepared().profile().is_mind()
                || entry.task_id.as_deref() != Some(task_id)
            {
                continue;
            }
            entry.ended = true;
            if let Some(outcome) = dispose_live_child(entry) {
                outcomes.insert(key.clone(), outcome);
            }
        }
        outcomes
    }

    /// Dispose every live child concurrently for Hub shutdown using the
    /// ADR-0004 default bounded timing ([`HUB_SHUTDOWN_WINDOW`]).
    ///
    /// All Sessions become terminal so no later transition can spawn a child.
    pub fn shutdown(&mut self) -> ShutdownReport {
        self.shutdown_with_options(DisposeOptions::default())
    }

    /// Dispose every live child concurrently with explicit bounded timing.
    ///
    /// Each live connection is moved to its own worker thread so disposal
    /// windows overlap; the total wait is one bounded window, not the sum over
    /// children. Per-child leftover warnings are aggregated into the returned
    /// report with only the logical session key and no process payload.
    pub fn shutdown_with_options(&mut self, options: DisposeOptions) -> ShutdownReport {
        let mut tasks: Vec<(String, RpcConnection)> = Vec::new();
        for (key, entry) in &mut self.entries {
            entry.ended = true;
            if let Some(connection) = entry.session.take_live_connection_for_disposal() {
                tasks.push((key.clone(), connection));
            }
        }
        let children = tasks.len();
        let results: Vec<(String, DisposeOutcome)> = std::thread::scope(|scope| {
            let mut joins = Vec::with_capacity(tasks.len());
            for (key, connection) in tasks {
                let fallback_key = key.clone();
                let handle = scope.spawn(move || (key, connection.dispose_gracefully(options)));
                joins.push((fallback_key, handle));
            }
            joins
                .into_iter()
                .map(|(fallback_key, handle)| match handle.join() {
                    Ok(result) => result,
                    Err(_) => (fallback_key, failed_disposal_outcome()),
                })
                .collect()
        });

        let mut exited = 0usize;
        let mut leftover_warnings = Vec::new();
        for (key, outcome) in results {
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.session.finish_detached_disposal();
            }
            if outcome.exited {
                exited += 1;
            }
            if outcome.leftover_warning {
                leftover_warnings.push(LeftoverWarning { session_key: key });
            }
        }
        ShutdownReport {
            children,
            exited,
            leftover_warnings,
        }
    }

    /// Apply startup interruption to every Drone without spawning any child.
    ///
    /// Mind children are left alive for the Hub lifetime. Any live Drone child
    /// is disposed; unspawned Drone Sessions stay unspawned and resumable.
    pub fn startup_interrupt(&mut self) {
        for entry in self.entries.values_mut() {
            let _ = apply_state_to_entry(entry, LifecycleState::Interrupted);
        }
    }
}

fn failed_disposal_outcome() -> DisposeOutcome {
    DisposeOutcome {
        leftover_warning: true,
        ..DisposeOutcome::nothing_to_dispose()
    }
}

fn apply_state_to_entry(
    entry: &mut SessionEntry<'_>,
    state: LifecycleState,
) -> Option<DisposeOutcome> {
    if entry.ended {
        return None;
    }
    match state {
        LifecycleState::Running | LifecycleState::Idle => None,
        LifecycleState::Interrupted => {
            match entry.session.prepared().profile().liveness() {
                SessionLiveness::DroneActive => dispose_live_child(entry),
                // Mind persists for the Hub lifetime with no idle reaping.
                SessionLiveness::HubLifetime => None,
            }
        }
        LifecycleState::Terminal => {
            entry.ended = true;
            dispose_live_child(entry)
        }
    }
}

fn dispose_live_child(entry: &mut SessionEntry<'_>) -> Option<DisposeOutcome> {
    if entry.session.is_spawned() {
        Some(entry.session.dispose_gracefully(DisposeOptions::default()))
    } else {
        None
    }
}

fn validate_identifier(value: String, invalid: LifecycleError) -> Result<String, LifecycleError> {
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(invalid);
    }
    Ok(value)
}

fn insert_entry<'a>(
    entries: &mut BTreeMap<String, SessionEntry<'a>>,
    key: String,
    entry: SessionEntry<'a>,
) -> Result<(), LifecycleError> {
    if entries.contains_key(&key) {
        return Err(LifecycleError::DuplicateSession);
    }
    entries.insert(key, entry);
    Ok(())
}
