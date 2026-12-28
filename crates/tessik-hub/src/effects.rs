//! Host effect dispatch seam for effect-bearing Card actions.
//!
//! Host chrome dispatches on the typed [`tessik_contract::CardEffect`] variant,
//! never on an action id (ADR 0006, 0011). This module defines the boundary
//! between the loopback server and the concrete host effect implementation.

use tessik_contract::{
    CardAnswer, CardEffectOpenProviderSettings, CardEffectRetryTurn, CardEffectStartNewSession,
    CardEffectUseOtherProvider, TurnCutoff,
};
use tessik_core::{CardEffectExecutionPlan, PreparedNewSession, SessionRecord};

/// Validated context for one effect-bearing Card resolution.
///
/// The loaded cut-off and Session facts are present only when the typed effect
/// references a cut-off id and the Record lookup found them; preparation runs
/// before the commit transaction re-validates the same facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEffectContext {
    pub card_id: String,
    pub revision_id: String,
    pub action_id: String,
    pub answers: Vec<CardAnswer>,
    pub cutoff: Option<TurnCutoff>,
    pub session: Option<SessionRecord>,
}

/// Typed failure returned by a host effect handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEffectError {
    message: String,
}

impl HostEffectError {
    /// Creates a failure with a human-readable message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// Returns the failure message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Pre-commit gate and preparation seam for the four ADR 0005 cut-off
/// recovery effects.
///
/// Implementations validate host readiness or prepare a fresh Session resource
/// for `start_new_session` before the store commits. They do not perform
/// post-commit external RPC work such as retrying a turn or respawning a child;
/// that belongs to [`HostEffectExecutor`].
pub trait HostEffectHandler: Send + Sync {
    fn open_provider_settings(
        &self,
        effect: &CardEffectOpenProviderSettings,
        context: &HostEffectContext,
    ) -> Result<(), HostEffectError>;
    fn retry_turn(
        &self,
        effect: &CardEffectRetryTurn,
        context: &HostEffectContext,
    ) -> Result<(), HostEffectError>;
    fn use_other_provider(
        &self,
        effect: &CardEffectUseOtherProvider,
        context: &HostEffectContext,
    ) -> Result<(), HostEffectError>;
    fn start_new_session(
        &self,
        effect: &CardEffectStartNewSession,
        context: &HostEffectContext,
    ) -> Result<PreparedNewSession, HostEffectError>;

    /// Discard a prepared new-session resource when the commit fails or the
    /// effect does not succeed. Implementations without temporary resources
    /// keep this default no-op.
    fn discard_prepared(&self, _prepared: &PreparedNewSession) {}
}

/// Post-commit execution seam for external host RPC work after a successful
/// effect commit and event publication.
pub trait HostEffectExecutor: Send + Sync {
    fn execute(&self, plan: &CardEffectExecutionPlan) -> Result<(), HostEffectError>;
}

/// Default handler used until a concrete host effect implementation is wired.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableHostEffectHandler;

impl HostEffectHandler for UnavailableHostEffectHandler {
    fn open_provider_settings(
        &self,
        _effect: &CardEffectOpenProviderSettings,
        _context: &HostEffectContext,
    ) -> Result<(), HostEffectError> {
        Err(HostEffectError::new("host effect handler unavailable"))
    }

    fn retry_turn(
        &self,
        _effect: &CardEffectRetryTurn,
        _context: &HostEffectContext,
    ) -> Result<(), HostEffectError> {
        Err(HostEffectError::new("host effect handler unavailable"))
    }

    fn use_other_provider(
        &self,
        _effect: &CardEffectUseOtherProvider,
        _context: &HostEffectContext,
    ) -> Result<(), HostEffectError> {
        Err(HostEffectError::new("host effect handler unavailable"))
    }

    fn start_new_session(
        &self,
        _effect: &CardEffectStartNewSession,
        _context: &HostEffectContext,
    ) -> Result<PreparedNewSession, HostEffectError> {
        Err(HostEffectError::new("host effect handler unavailable"))
    }
}

/// Default executor used until a concrete host RPC implementation is wired.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableHostEffectExecutor;

impl HostEffectExecutor for UnavailableHostEffectExecutor {
    fn execute(&self, _plan: &CardEffectExecutionPlan) -> Result<(), HostEffectError> {
        Err(HostEffectError::new("host effect handler unavailable"))
    }
}

/// Debug-build-only success seam selected by the card harness so successful
/// effect answers can be exercised against the real binary.
#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HarnessHostEffectHandler;

#[cfg(debug_assertions)]
impl HostEffectHandler for HarnessHostEffectHandler {
    fn open_provider_settings(
        &self,
        _effect: &CardEffectOpenProviderSettings,
        _context: &HostEffectContext,
    ) -> Result<(), HostEffectError> {
        Ok(())
    }

    fn retry_turn(
        &self,
        _effect: &CardEffectRetryTurn,
        _context: &HostEffectContext,
    ) -> Result<(), HostEffectError> {
        Ok(())
    }

    fn use_other_provider(
        &self,
        _effect: &CardEffectUseOtherProvider,
        _context: &HostEffectContext,
    ) -> Result<(), HostEffectError> {
        Ok(())
    }

    fn start_new_session(
        &self,
        _effect: &CardEffectStartNewSession,
        _context: &HostEffectContext,
    ) -> Result<PreparedNewSession, HostEffectError> {
        Err(HostEffectError::new(
            "harness effect handler does not prepare sessions",
        ))
    }
}

/// Debug-build-only post-commit executor matching [`HarnessHostEffectHandler`].
#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HarnessHostEffectExecutor;

#[cfg(debug_assertions)]
impl HostEffectExecutor for HarnessHostEffectExecutor {
    fn execute(&self, _plan: &CardEffectExecutionPlan) -> Result<(), HostEffectError> {
        Ok(())
    }
}
