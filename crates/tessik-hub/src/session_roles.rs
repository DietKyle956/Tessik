//! Runtime-only session role registry (ADR 0005, TES-79).
//!
//! Tracks the role, current explicit target, and pending target for running
//! chat Sessions. Role override commands notify this registry; each Session's
//! [`SessionRoleControl`] implementation owns the process/RPC work, key reads,
//! and transcript persistence. The registry holds no secrets and performs no
//! I/O.
//!
//! This registry is the required Hub seam for future TES-28/TES-31 Session
//! lifecycle registration. No production Session runtime is registered yet and
//! the snapshot Session list stays empty. Type variant mapping for durable
//! cut-off classification and recovery Cards belongs to TES-80; TES-79 only
//! returns and logs the typed outcome.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use tessik_agent::SessionTargetOutcome;
use tessik_contract::{ModelRole, Provider};
use tessik_core::{RoleChangePlan, SessionTarget, plan_role_change};

/// Registration of one running chat Session with the role registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRegistration {
    pub session_key: String,
    pub role: ModelRole,
    pub target: SessionTarget,
}

/// Refusal when registering a Session with the role registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRoleRegistryError {
    InvalidSessionKey,
    DuplicateSession,
    SubMindHasNoSession,
}

impl SessionRoleRegistryError {
    /// Human-readable, payload-free message for this refusal.
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidSessionKey => "session key is invalid",
            Self::DuplicateSession => "session key already exists",
            Self::SubMindHasNoSession => "sub_mind has no Session",
        }
    }

    /// Stable machine-readable error code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidSessionKey => "invalid_session_key",
            Self::DuplicateSession => "duplicate_session",
            Self::SubMindHasNoSession => "sub_mind_has_no_session",
        }
    }
}

impl std::fmt::Display for SessionRoleRegistryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for SessionRoleRegistryError {}

/// Failure reported by a Session control while applying a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleApplyError {
    AuthMissing { provider: Provider },
    Busy,
    Unavailable,
}

impl RoleApplyError {
    /// Human-readable, payload-free message for this failure.
    pub const fn message(self) -> &'static str {
        match self {
            Self::AuthMissing { .. } => "provider key is missing",
            Self::Busy => "session is busy",
            Self::Unavailable => "session is unavailable",
        }
    }
}

impl std::fmt::Display for RoleApplyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for RoleApplyError {}

/// Per-Session execution seam for process/RPC work and key custody.
pub trait SessionRoleControl: Send + Sync {
    /// Whether the Session is at an idle boundary safe for a role change.
    fn is_idle(&self) -> bool;

    /// Apply an explicit provider, model, and thinking target.
    fn apply_role_target(
        &self,
        target: &SessionTarget,
    ) -> Result<SessionTargetOutcome, RoleApplyError>;
}

/// Result of notifying or applying a role change for one Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleChangeOutcome {
    Unchanged,
    Applied,
    Respawned,
    Deferred,
    AuthMissing { provider: Provider },
    Failed,
}

impl RoleChangeOutcome {
    /// Human-readable, payload-free message for this outcome.
    pub const fn message(self) -> &'static str {
        match self {
            Self::Unchanged => "session role target unchanged",
            Self::Applied => "session role target applied",
            Self::Respawned => "session role target respawned",
            Self::Deferred => "session role change deferred",
            Self::AuthMissing { .. } => "provider key is missing",
            Self::Failed => "session role change failed",
        }
    }
}

impl std::fmt::Display for RoleChangeOutcome {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

/// Outcome of one Session's role change notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleChangeResult {
    pub session_key: String,
    pub role: ModelRole,
    pub outcome: RoleChangeOutcome,
}

struct Entry {
    role: ModelRole,
    current: SessionTarget,
    pending: Option<SessionTarget>,
    control: Arc<dyn SessionRoleControl>,
    generation: u64,
    version: u64,
    applying_target: Option<SessionTarget>,
}

#[derive(Default)]
struct Inner {
    entries: BTreeMap<String, Entry>,
    next_generation: u64,
}

enum RegistryStep {
    Return(RoleChangeOutcome),
    NeedIdle,
    Apply {
        generation: u64,
        target: SessionTarget,
    },
}

/// Thread-safe runtime registry of chat Sessions and their role targets.
#[derive(Default)]
pub struct SessionRoleRegistry {
    inner: Mutex<Inner>,
}

impl SessionRoleRegistry {
    /// Construct an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Register a running chat Session with its current explicit target.
    pub fn register(
        &self,
        registration: SessionRegistration,
        control: Arc<dyn SessionRoleControl>,
    ) -> Result<(), SessionRoleRegistryError> {
        if registration.session_key.is_empty()
            || registration.session_key.chars().any(char::is_control)
        {
            return Err(SessionRoleRegistryError::InvalidSessionKey);
        }
        let mut inner = self.lock();
        if inner.entries.contains_key(&registration.session_key) {
            return Err(SessionRoleRegistryError::DuplicateSession);
        }
        if registration.role == ModelRole::SubMind {
            return Err(SessionRoleRegistryError::SubMindHasNoSession);
        }
        let next_generation = inner.next_generation.wrapping_add(1);
        inner.next_generation = next_generation;
        inner.entries.insert(
            registration.session_key,
            Entry {
                role: registration.role,
                current: registration.target,
                pending: None,
                control,
                generation: next_generation,
                version: 0,
                applying_target: None,
            },
        );
        Ok(())
    }

    /// Remove a Session registration, returning whether it existed.
    pub fn unregister(&self, session_key: &str) -> bool {
        self.lock().entries.remove(session_key).is_some()
    }

    /// Notify every tracked Session of `role` of a new effective target.
    pub fn on_role_changed(
        &self,
        role: ModelRole,
        target: &SessionTarget,
    ) -> Vec<RoleChangeResult> {
        if role == ModelRole::SubMind {
            return Vec::new();
        }
        let keys: Vec<String> = {
            let inner = self.lock();
            inner
                .entries
                .iter()
                .filter(|(_, entry)| entry.role == role)
                .map(|(key, _)| key.clone())
                .collect()
        };
        let mut results = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(result) = self.handle_role_change(&key, role, target) {
                results.push(result);
            }
        }
        results
    }

    /// Apply a Session's pending target when it reaches an idle boundary.
    pub fn on_session_idle(&self, session_key: &str) -> Option<RoleChangeResult> {
        let (role, control, generation, target) = {
            let mut inner = self.lock();
            let entry = inner.entries.get_mut(session_key)?;
            let role = entry.role;
            let desired = entry.pending.clone()?;
            match advance_entry(entry, desired, Some(true)) {
                RegistryStep::Return(outcome) => {
                    return Some(RoleChangeResult {
                        session_key: session_key.to_string(),
                        role,
                        outcome,
                    });
                }
                RegistryStep::NeedIdle => return None,
                RegistryStep::Apply { generation, target } => {
                    (role, Arc::clone(&entry.control), generation, target)
                }
            }
        };

        let result = control.apply_role_target(&target);
        let outcome = self.finish_apply(session_key, generation, &target, result);
        Some(RoleChangeResult {
            session_key: session_key.to_string(),
            role,
            outcome,
        })
    }

    fn handle_role_change(
        &self,
        session_key: &str,
        role: ModelRole,
        desired: &SessionTarget,
    ) -> Option<RoleChangeResult> {
        let (control, generation, version) = {
            let mut inner = self.lock();
            let entry = inner.entries.get_mut(session_key)?;
            if entry.role != role {
                return None;
            }
            match advance_entry(entry, desired.clone(), None) {
                RegistryStep::Return(outcome) => {
                    return Some(RoleChangeResult {
                        session_key: session_key.to_string(),
                        role,
                        outcome,
                    });
                }
                RegistryStep::NeedIdle => {
                    (Arc::clone(&entry.control), entry.generation, entry.version)
                }
                RegistryStep::Apply { .. } => return None,
            }
        };

        let idle = control.is_idle();

        enum Action {
            Return(RoleChangeOutcome),
            Apply { target: SessionTarget },
        }

        let action = {
            let mut inner = self.lock();
            let entry = inner.entries.get_mut(session_key)?;
            if entry.generation != generation {
                return None;
            }
            if entry.version != version {
                // A newer role change or apply mutated this entry while idle
                // state was being checked; never overwrite its pending state.
                let outcome = stale_outcome(entry, desired);
                return Some(RoleChangeResult {
                    session_key: session_key.to_string(),
                    role,
                    outcome,
                });
            }
            match advance_entry(entry, desired.clone(), Some(idle)) {
                RegistryStep::Return(outcome) => Action::Return(outcome),
                RegistryStep::Apply { target, .. } => Action::Apply { target },
                RegistryStep::NeedIdle => return None,
            }
        };

        let outcome = match action {
            Action::Return(outcome) => outcome,
            Action::Apply { target } => {
                let result = control.apply_role_target(&target);
                self.finish_apply(session_key, generation, &target, result)
            }
        };
        Some(RoleChangeResult {
            session_key: session_key.to_string(),
            role,
            outcome,
        })
    }

    fn finish_apply(
        &self,
        session_key: &str,
        generation: u64,
        target: &SessionTarget,
        result: Result<SessionTargetOutcome, RoleApplyError>,
    ) -> RoleChangeOutcome {
        let mut inner = self.lock();
        let Some(entry) = inner.entries.get_mut(session_key) else {
            return outcome_from_result(result);
        };
        if entry.generation != generation {
            return outcome_from_result(result);
        }
        entry.applying_target = None;
        entry.version = entry.version.wrapping_add(1);
        let has_newer_pending = entry.pending.is_some();
        match result {
            Ok(SessionTargetOutcome::Unchanged) => RoleChangeOutcome::Unchanged,
            Ok(SessionTargetOutcome::Applied) => {
                entry.current = target.clone();
                RoleChangeOutcome::Applied
            }
            Ok(SessionTargetOutcome::Respawned) => {
                entry.current = target.clone();
                RoleChangeOutcome::Respawned
            }
            Err(RoleApplyError::AuthMissing { provider }) => {
                if !has_newer_pending {
                    entry.pending = Some(target.clone());
                }
                RoleChangeOutcome::AuthMissing { provider }
            }
            Err(RoleApplyError::Busy) => {
                if !has_newer_pending {
                    entry.pending = Some(target.clone());
                }
                RoleChangeOutcome::Deferred
            }
            Err(RoleApplyError::Unavailable) => RoleChangeOutcome::Failed,
        }
    }
}

fn advance_entry(entry: &mut Entry, desired: SessionTarget, idle: Option<bool>) -> RegistryStep {
    // While an apply is in flight, plan against the in-flight target rather
    // than the stale committed current target. A request to return to the old
    // current target is still a real change and must survive as pending.
    let effective = entry.applying_target.as_ref().unwrap_or(&entry.current);
    let plan = plan_role_change(effective, &desired);
    if entry.applying_target.is_some() {
        // Concurrent role changes during an apply are always preserved as the
        // latest pending target and deferred; never clear a newer pending.
        entry.pending = Some(desired);
        entry.version = entry.version.wrapping_add(1);
        return RegistryStep::Return(RoleChangeOutcome::Deferred);
    }
    if matches!(plan, RoleChangePlan::NoChange) {
        entry.pending = None;
        entry.version = entry.version.wrapping_add(1);
        return RegistryStep::Return(RoleChangeOutcome::Unchanged);
    }
    match idle {
        None => RegistryStep::NeedIdle,
        Some(false) => {
            entry.pending = Some(desired);
            entry.version = entry.version.wrapping_add(1);
            RegistryStep::Return(RoleChangeOutcome::Deferred)
        }
        Some(true) => {
            entry.applying_target = Some(desired.clone());
            entry.pending = None;
            entry.version = entry.version.wrapping_add(1);
            RegistryStep::Apply {
                generation: entry.generation,
                target: desired,
            }
        }
    }
}

fn stale_outcome(entry: &Entry, desired: &SessionTarget) -> RoleChangeOutcome {
    let effective = entry.applying_target.as_ref().unwrap_or(&entry.current);
    if entry.applying_target.is_none()
        && matches!(
            plan_role_change(effective, desired),
            RoleChangePlan::NoChange
        )
    {
        RoleChangeOutcome::Unchanged
    } else {
        RoleChangeOutcome::Deferred
    }
}

fn outcome_from_result(result: Result<SessionTargetOutcome, RoleApplyError>) -> RoleChangeOutcome {
    match result {
        Ok(SessionTargetOutcome::Unchanged) => RoleChangeOutcome::Unchanged,
        Ok(SessionTargetOutcome::Applied) => RoleChangeOutcome::Applied,
        Ok(SessionTargetOutcome::Respawned) => RoleChangeOutcome::Respawned,
        Err(RoleApplyError::AuthMissing { provider }) => {
            RoleChangeOutcome::AuthMissing { provider }
        }
        Err(RoleApplyError::Busy) => RoleChangeOutcome::Deferred,
        Err(RoleApplyError::Unavailable) => RoleChangeOutcome::Failed,
    }
}
