//! Host effect dispatch seam for effect-bearing Card actions.
//!
//! Host chrome dispatches on the typed [`tessik_contract::CardEffect`] variant,
//! never on an action id (ADR 0006, 0011). This module defines the boundary
//! between the loopback server and the concrete host effect implementation.

use tessik_contract::{
    CardAnswer, CardEffectOpenProviderSettings, CardEffectRetryTurn, CardEffectStartNewSession,
    CardEffectUseOtherProvider,
};

/// Validated context for one effect-bearing Card resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEffectContext {
    pub card_id: String,
    pub revision_id: String,
    pub action_id: String,
    pub answers: Vec<CardAnswer>,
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

/// Typed dispatch target for the four ADR 0005 cut-off recovery effects.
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
    ) -> Result<(), HostEffectError>;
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
    ) -> Result<(), HostEffectError> {
        Err(HostEffectError::new("host effect handler unavailable"))
    }
}
