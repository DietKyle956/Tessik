//! Pure provider cut-off classification and identifier helpers (ADR 0005).
//!
//! Classification uses only raw typed adapter fields (`stopReason`,
//! `errorStatus`, `errorId`, `retryable`) plus host key state. Provider
//! `errorMessage` prose is never accepted or read; `errorId` flags decode from
//! the pinned OMP bitmask. This module performs no I/O and has no clock or
//! keychain dependency.

use tessik_contract::{
    CutoffKind, EntityId, ProviderStatus, ProviderVerification, SessionTurnFailed,
};
use uuid::Uuid;

/// Pinned OMP v18.12.6 `errorId` bitmask flags.
///
/// Values come from `@oh-my-pi/pi-ai` v18.12.6, matching the OMP version
/// pinned in `resources/omp/manifest.json`. Classification tests each bit with
/// `(error_id & flag) != 0`; unclassified ids may be raw HTTP status values or
/// zero and must not be inferred as semantic flags.
pub const OMP_ERROR_TRANSIENT: u64 = 0x0002_0000;
/// Pinned OMP v18.12.6 timeout flag.
pub const OMP_ERROR_TIMEOUT: u64 = 0x0004_0000;
/// Pinned OMP v18.12.6 usage-limit flag.
pub const OMP_ERROR_USAGE_LIMIT: u64 = 0x0008_0000;
/// Pinned OMP v18.12.6 context-overflow flag.
pub const OMP_ERROR_CONTEXT_OVERFLOW: u64 = 0x0080_0000;
/// Pinned OMP v18.12.6 authentication-failure flag.
pub const OMP_ERROR_AUTH_FAILED: u64 = 0x0100_0000;
/// Pinned OMP v18.12.6 OAuth-expiry flag.
pub const OMP_ERROR_OAUTH_EXPIRY: u64 = 0x4000_0000;
/// Pinned OMP v18.12.6 error class field mask bit (not a failure kind).
pub const OMP_ERROR_CLASS: u64 = 0x1000;

/// Raw typed fields from one failed turn used for cut-off classification.
///
/// Mirrors the typed adapter fields without the `errorMessage` prose field;
/// [`CutoffFields::from_turn_failed`] drops prose explicitly so it can never
/// influence classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutoffFields<'a> {
    /// Raw normalized stop reason string.
    pub stop_reason: &'a str,
    /// Raw provider HTTP status when reported.
    pub error_status: Option<u16>,
    /// Raw OMP error bitmask when reported.
    pub error_id: Option<u64>,
    /// Whether the adapter marked the failure retryable.
    pub retryable: Option<bool>,
}

impl<'a> CutoffFields<'a> {
    /// Project the typed fields from a normalized failed-turn record.
    ///
    /// Deliberately ignores `error_message`; prompts and error prose never
    /// participate in classification (ADR 0004, 0005).
    pub fn from_turn_failed(failed: &'a SessionTurnFailed) -> Self {
        Self {
            stop_reason: failed.stop_reason.as_str(),
            error_status: failed.error_status,
            error_id: failed.error_id.map(u64::from),
            retryable: failed.retryable,
        }
    }
}

/// Host state for the selected chat provider's key (ADR 0005).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderKeyState {
    /// Whether a key is present in the OS keychain.
    pub configured: bool,
    /// Whether the OS keychain could not be reached.
    pub keychain_unavailable: bool,
    /// Last recorded provider key verification result.
    pub verification: ProviderVerification,
}

impl From<&ProviderStatus> for ProviderKeyState {
    fn from(status: &ProviderStatus) -> Self {
        Self {
            configured: status.configured,
            keychain_unavailable: false,
            verification: status.verification,
        }
    }
}

fn error_id_has(error_id: Option<u64>, flag: u64) -> bool {
    error_id.is_some_and(|value| (value & flag) != 0)
}

/// Classify host key state before any provider request is attempted.
///
/// A missing key or unavailable keychain returns `auth_missing`; a stored
/// verification rejection returns `auth_rejected`; otherwise `None` means the
/// request may proceed. Precedence follows ADR 0005: `auth_missing` before
/// `auth_rejected`.
pub fn classify_pre_request_key_state(key_state: &ProviderKeyState) -> Option<CutoffKind> {
    if key_state.keychain_unavailable || !key_state.configured {
        return Some(CutoffKind::AuthMissing);
    }
    if key_state.verification == ProviderVerification::Rejected {
        return Some(CutoffKind::AuthRejected);
    }
    None
}

/// Classify one failed turn into a cut-off kind, or `None` when it is not a
/// cut-off.
///
/// `stopReason: aborted` is a user or host abort and `stopReason: length` is
/// OMP context management; neither is a cut-off. Otherwise precedence is
/// `auth_missing` > `auth_rejected` > `rate_limited` > `context_overflow` >
/// `network_transient` > `unknown` (ADR 0005).
pub fn classify_turn_cutoff(
    fields: &CutoffFields<'_>,
    key_state: &ProviderKeyState,
) -> Option<CutoffKind> {
    if matches!(fields.stop_reason, "aborted" | "length") {
        return None;
    }
    if let Some(kind) = classify_pre_request_key_state(key_state) {
        return Some(kind);
    }
    let error_id = fields.error_id;
    if matches!(fields.error_status, Some(401 | 403))
        || error_id_has(error_id, OMP_ERROR_AUTH_FAILED)
        || error_id_has(error_id, OMP_ERROR_OAUTH_EXPIRY)
    {
        return Some(CutoffKind::AuthRejected);
    }
    if fields.error_status == Some(429) || error_id_has(error_id, OMP_ERROR_USAGE_LIMIT) {
        return Some(CutoffKind::RateLimited);
    }
    if error_id_has(error_id, OMP_ERROR_CONTEXT_OVERFLOW) {
        return Some(CutoffKind::ContextOverflow);
    }
    if error_id_has(error_id, OMP_ERROR_TRANSIENT)
        || error_id_has(error_id, OMP_ERROR_TIMEOUT)
        || fields.retryable == Some(true)
    {
        return Some(CutoffKind::NetworkTransient);
    }
    Some(CutoffKind::Unknown)
}

/// Generate a new turn cut-off identifier as a lowercase UUIDv7 string.
pub fn new_turn_cutoff_id() -> EntityId {
    Uuid::now_v7().to_string()
}
