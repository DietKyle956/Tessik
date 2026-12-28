//! Pure automatic retry and context-overflow recovery planning (ADR 0005, TES-81).
//!
//! Chat Sessions get at most one automatic retry for `network_transient`
//! after a fixed delay, and at most one compact-then-retry for residual
//! `context_overflow`; auth, rate-limit, and unknown cut-offs never retry.
//! Sub-Mind calls never retry and never stall a caller. Delay and decision
//! derive only from injected `now_ms`; no ambient clock, filesystem, network,
//! or process I/O happens here.

use tessik_contract::{CutoffKind, ModelRole};

/// Delay before the single automatic retry of a `network_transient` failure.
pub const NETWORK_TRANSIENT_RETRY_DELAY_MS: i64 = 2_000;

/// In-memory per-Session attempt progress supplied by the caller for one
/// retry decision; not persisted state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryState {
    /// Whether the single automatic `network_transient` retry has been used.
    pub automatic_retry_used: bool,
    /// Whether the single compact-then-retry for `context_overflow` has run.
    pub overflow_compact_used: bool,
}

/// Next retry or recovery decision for one failed model call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryPlan {
    /// Schedule the one automatic retry at the absolute injected time.
    ScheduleTransientRetry { retry_at_ms: i64 },
    /// Run one OMP `compact` then retry the failed turn once with no Card.
    CompactThenRetry,
    /// Stop and surface the cut-off for its recovery path.
    StopForRecovery { kind: CutoffKind },
    /// Sub-Mind never retries, compacts, or stalls.
    SubMindNoRetry,
}

/// Recovery path offered when a cut-off stops the Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryPath {
    /// Retry the retained failed turn once.
    RetryTurn,
    /// Open provider settings to add or replace a key.
    OpenProviderSettings,
    /// Start a new conversation for the Task.
    StartNewSession,
}

/// Plan the next step after a failed call of `kind` for `role`.
pub fn plan_retry(kind: CutoffKind, role: ModelRole, state: RetryState, now_ms: i64) -> RetryPlan {
    if role == ModelRole::SubMind {
        return RetryPlan::SubMindNoRetry;
    }
    match kind {
        CutoffKind::NetworkTransient if !state.automatic_retry_used => {
            RetryPlan::ScheduleTransientRetry {
                retry_at_ms: now_ms.saturating_add(NETWORK_TRANSIENT_RETRY_DELAY_MS),
            }
        }
        CutoffKind::ContextOverflow if !state.overflow_compact_used => RetryPlan::CompactThenRetry,
        _ => RetryPlan::StopForRecovery { kind },
    }
}

/// Select the recovery path for a cut-off that stopped the Session
/// (ADR 0005 Card actions).
pub fn recovery_path(kind: CutoffKind) -> RecoveryPath {
    match kind {
        CutoffKind::AuthMissing | CutoffKind::AuthRejected => RecoveryPath::OpenProviderSettings,
        CutoffKind::ContextOverflow => RecoveryPath::StartNewSession,
        CutoffKind::RateLimited | CutoffKind::NetworkTransient | CutoffKind::Unknown => {
            RecoveryPath::RetryTurn
        }
    }
}
