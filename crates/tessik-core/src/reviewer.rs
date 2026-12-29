//! Pure Special Circumstances provider-conflict decision (ADR 0005).
//!
//! A Special Circumstances Drone reviews another Drone's completed work and
//! must run on a provider different from the reviewed Drone's. This module
//! owns the pure decision that refuses when both roles resolve to the same
//! provider: no filesystem, network, process, clock, or Record I/O occurs
//! here. The Hub consumes the decision in its provider-conflict Card
//! emission, emitting nothing when the providers differ and committing the
//! recovery Card on conflict.

use tessik_contract::Provider;

/// Refusal for a Special Circumstances review whose provider equals the
/// reviewed Drone's provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewerProviderConflict {
    /// The provider both roles resolved to.
    pub provider: Provider,
}

impl ReviewerProviderConflict {
    /// Stable machine-readable refusal code.
    pub fn code(self) -> &'static str {
        "reviewer_provider_conflict"
    }

    /// Human-readable, payload-free message for this refusal.
    pub fn message(&self) -> &'static str {
        "special circumstances review requires a provider other than the \
         reviewed Drone's"
    }
}

impl std::fmt::Display for ReviewerProviderConflict {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ReviewerProviderConflict {}

/// Decide whether a Special Circumstances review conflicts with the reviewed
/// Drone's provider.
///
/// Equal providers refuse with [`ReviewerProviderConflict`]; different
/// providers pass. The inputs are explicit `Provider` values: the resolved
/// Special Circumstances provider and the reviewed Drone's recorded active
/// provider. The decision is pure and performs no mutation.
pub fn reviewer_provider_conflict(
    special_circumstances_provider: Provider,
    reviewed_drone_provider: Provider,
) -> Result<(), ReviewerProviderConflict> {
    if special_circumstances_provider == reviewed_drone_provider {
        return Err(ReviewerProviderConflict {
            provider: special_circumstances_provider,
        });
    }
    Ok(())
}
