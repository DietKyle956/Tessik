//! Pure Card effect gate and execution planning (ADR 0005, ADR 0006).
//!
//! The host dispatches on the typed [`CardEffect`] variant, never on an action
//! id, and re-validates every precondition before any mutation. This module
//! performs no I/O and has no clock or store dependency.

use tessik_contract::{
    CARD_EFFECT_ERROR_MAX_BYTES, CardEffect, EntityId, ModelRole, Provider, RoleAssignment,
    SessionKind, SessionRenewedReason, TurnCutoff, TurnCutoffStatus,
};

use crate::model_roles::{repin_role_assignment, validate_role_assignment};
use crate::session::{
    RenewSessionRecord, SessionLedgerError, SessionRecord, SessionRowStatus,
    validate_renew_session_record,
};

pub use crate::card::{card_actions_reference_cutoff, card_effect_cutoff_id};

/// Prepared fresh Session generation facts for `start_new_session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedNewSession {
    pub previous_session_id: EntityId,
    pub id: EntityId,
    pub kind: SessionKind,
    pub session_dir: String,
    pub native_session_file: String,
    pub stamp: String,
    pub prompt_hash: String,
    pub tools_hash: String,
    pub cwd: String,
    pub created_at_ms: i64,
}

/// Build and validate the Session renewal record for a prepared fresh
/// generation.
///
/// Both the Card effect gate and the store's atomic `start_new_session`
/// transaction use this constructor so validation and construction cannot
/// drift.
pub fn build_new_session_renewal(
    prepared: &PreparedNewSession,
) -> Result<RenewSessionRecord, SessionLedgerError> {
    let renewal = RenewSessionRecord {
        previous_session_id: prepared.previous_session_id.clone(),
        id: prepared.id.clone(),
        kind: prepared.kind,
        session_dir: prepared.session_dir.clone(),
        native_session_file: prepared.native_session_file.clone(),
        stamp: prepared.stamp.clone(),
        prompt_hash: prepared.prompt_hash.clone(),
        tools_hash: prepared.tools_hash.clone(),
        cwd: prepared.cwd.clone(),
        reason: SessionRenewedReason::ContextOverflow,
        resume_failure: None,
        created_at_ms: prepared.created_at_ms,
    };
    validate_renew_session_record(&renewal)?;
    Ok(renewal)
}

/// Host-owned facts consumed by the Card effect gate.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CardEffectHostFacts {
    pub other_provider_configured: bool,
    pub other_provider_assignment: Option<RoleAssignment>,
    pub prepared_new_session: Option<PreparedNewSession>,
    pub host_failure: Option<String>,
}

/// Planned host operation for one validated Card effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardEffectExecutionPlan {
    OpenProviderSettings {
        provider: Provider,
    },
    RetryTurn {
        session_id: EntityId,
    },
    UseOtherProvider {
        session_id: EntityId,
        role: ModelRole,
        assignment: RoleAssignment,
    },
    /// Cutoff-free provider switch for the Special Circumstances reviewer.
    ///
    /// Re-pins the target role without consuming a paused turn, so it never
    /// carries a cutoff or Session. Planned only from a `use_other_provider`
    /// effect whose `cutoff_id` is null.
    OverrideRole {
        role: ModelRole,
        assignment: RoleAssignment,
    },
    StartNewSession {
        previous_session_id: EntityId,
        session_id: EntityId,
        session_dir: String,
    },
}

/// Outcome of validating one Card effect against current Record facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardEffectPlanOutcome {
    Succeeded(CardEffectExecutionPlan),
    Failed { message: String },
}

fn failed(message: impl Into<String>) -> CardEffectPlanOutcome {
    CardEffectPlanOutcome::Failed {
        message: message.into(),
    }
}

fn is_chat_role(role: ModelRole) -> bool {
    matches!(
        role,
        ModelRole::Mind | ModelRole::Drone | ModelRole::SpecialCircumstances
    )
}

fn validate_cutoff_and_session<'a>(
    cutoff_id: &str,
    card_id: &str,
    card_session_id: Option<&str>,
    cutoff: Option<&'a TurnCutoff>,
    session: Option<&'a SessionRecord>,
) -> Result<(&'a TurnCutoff, &'a SessionRecord), String> {
    let cutoff = cutoff.ok_or_else(|| "cutoff not found".to_string())?;
    if cutoff.id != cutoff_id {
        return Err("cutoff does not match the effect".to_string());
    }
    if cutoff.status != TurnCutoffStatus::Open {
        return Err("cutoff is not open".to_string());
    }
    if cutoff.card_id.as_deref() != Some(card_id) {
        return Err("cutoff is not linked to this card".to_string());
    }
    if let Some(card_session_id) = card_session_id
        && card_session_id != cutoff.session_id
    {
        return Err("cutoff session does not match the card session".to_string());
    }
    let session = session.ok_or_else(|| "session not found".to_string())?;
    if session.id != cutoff.session_id {
        return Err("session does not match the cutoff".to_string());
    }
    if session.status != SessionRowStatus::Open {
        return Err("session is not open".to_string());
    }
    Ok((cutoff, session))
}

fn host_failure_outcome(facts: &CardEffectHostFacts) -> Option<CardEffectPlanOutcome> {
    facts
        .host_failure
        .as_deref()
        .map(|message| failed(normalize_effect_error_message(message)))
}

/// Validate the host-owned facts behind one `use_other_provider` switch and
/// return the re-pinned assignment both the cutoff-bearing retry path and
/// the cutoff-free override path require. Error messages are user-safe
/// refusals shared verbatim by both paths.
fn validate_provider_switch_assignment(
    target_role: ModelRole,
    provider: Provider,
    facts: &CardEffectHostFacts,
) -> Result<RoleAssignment, String> {
    if !facts.other_provider_configured {
        return Err("provider is not configured".to_string());
    }
    if !provider.is_chat() {
        return Err("use other provider requires a chat provider".to_string());
    }
    if !is_chat_role(target_role) {
        return Err("target role must be a chat role".to_string());
    }
    let Some(assignment) = &facts.other_provider_assignment else {
        return Err("other provider assignment is not available".to_string());
    };
    if let Err(error) = validate_role_assignment(target_role, assignment) {
        return Err(error.message().to_string());
    }
    if assignment.provider != provider {
        return Err("other provider assignment does not match the selected provider".to_string());
    }
    let expected = match repin_role_assignment(target_role, provider) {
        Ok(expected) => expected,
        Err(error) => return Err(error.message().to_string()),
    };
    if assignment != &expected {
        return Err("other provider assignment does not match the role default".to_string());
    }
    Ok(assignment.clone())
}

/// Normalize a failed effect message to a bounded, user-safe string.
///
/// Surrounding whitespace is trimmed, an empty or whitespace-only message
/// falls back to `"effect failed"`, and oversized messages are truncated at a
/// UTF-8 character boundary to at most [`CARD_EFFECT_ERROR_MAX_BYTES`].
pub fn normalize_effect_error_message(message: &str) -> String {
    const FALLBACK: &str = "effect failed";
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return FALLBACK.to_string();
    }
    if trimmed.len() <= CARD_EFFECT_ERROR_MAX_BYTES {
        return trimmed.to_string();
    }
    let mut end = CARD_EFFECT_ERROR_MAX_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = trimmed[..end].trim_end();
    if truncated.is_empty() {
        FALLBACK.to_string()
    } else {
        truncated.to_string()
    }
}

/// Validate a Card effect and produce its execution plan without mutating.
pub fn plan_card_effect(
    effect: &CardEffect,
    card_id: &str,
    card_session_id: Option<&str>,
    cutoff: Option<&TurnCutoff>,
    session: Option<&SessionRecord>,
    facts: &CardEffectHostFacts,
) -> CardEffectPlanOutcome {
    match effect {
        CardEffect::OpenProviderSettings(payload) => {
            if !payload.provider.is_chat() {
                return failed("provider settings require a chat provider");
            }
            if let Some(outcome) = host_failure_outcome(facts) {
                return outcome;
            }
            CardEffectPlanOutcome::Succeeded(CardEffectExecutionPlan::OpenProviderSettings {
                provider: payload.provider,
            })
        }
        CardEffect::RetryTurn(payload) => {
            let (cutoff, _) = match validate_cutoff_and_session(
                &payload.cutoff_id,
                card_id,
                card_session_id,
                cutoff,
                session,
            ) {
                Ok(validated) => validated,
                Err(message) => return failed(message),
            };
            if let Some(outcome) = host_failure_outcome(facts) {
                return outcome;
            }
            CardEffectPlanOutcome::Succeeded(CardEffectExecutionPlan::RetryTurn {
                session_id: cutoff.session_id.clone(),
            })
        }
        CardEffect::UseOtherProvider(payload) => {
            let Some(cutoff_id) = payload.cutoff_id.as_deref() else {
                // A null cutoff carries no paused turn: plan the pure role
                // override used by the Special Circumstances reviewer flow
                // and require no cutoff or Session.
                if let Some(outcome) = host_failure_outcome(facts) {
                    return outcome;
                }
                if payload.target_role != ModelRole::SpecialCircumstances {
                    return failed(
                        "null cutoff use other provider requires the special_circumstances role",
                    );
                }
                return match validate_provider_switch_assignment(
                    payload.target_role,
                    payload.provider,
                    facts,
                ) {
                    Ok(assignment) => {
                        CardEffectPlanOutcome::Succeeded(CardEffectExecutionPlan::OverrideRole {
                            role: payload.target_role,
                            assignment,
                        })
                    }
                    Err(message) => failed(message),
                };
            };
            let (cutoff, _) = match validate_cutoff_and_session(
                cutoff_id,
                card_id,
                card_session_id,
                cutoff,
                session,
            ) {
                Ok(validated) => validated,
                Err(message) => return failed(message),
            };
            if let Some(outcome) = host_failure_outcome(facts) {
                return outcome;
            }
            let assignment = match validate_provider_switch_assignment(
                payload.target_role,
                payload.provider,
                facts,
            ) {
                Ok(assignment) => assignment,
                Err(message) => return failed(message),
            };
            CardEffectPlanOutcome::Succeeded(CardEffectExecutionPlan::UseOtherProvider {
                session_id: cutoff.session_id.clone(),
                role: payload.target_role,
                assignment,
            })
        }
        CardEffect::StartNewSession(payload) => {
            let (cutoff, session) = match validate_cutoff_and_session(
                &payload.cutoff_id,
                card_id,
                card_session_id,
                cutoff,
                session,
            ) {
                Ok(validated) => validated,
                Err(message) => return failed(message),
            };
            if let Some(outcome) = host_failure_outcome(facts) {
                return outcome;
            }
            let Some(prepared) = &facts.prepared_new_session else {
                return failed("new session was not prepared");
            };
            if prepared.previous_session_id != cutoff.session_id {
                return failed("new session does not replace the cutoff session");
            }
            if let Err(error) = build_new_session_renewal(prepared) {
                return failed(error.message());
            }
            if prepared.kind != session.kind {
                return failed("new session kind must match the previous session");
            }
            if prepared.session_dir != session.session_dir {
                return failed(SessionLedgerError::SessionDirMismatch.message());
            }
            if prepared.created_at_ms < session.created_at_ms {
                return failed("new session timestamp precedes the previous session");
            }
            CardEffectPlanOutcome::Succeeded(CardEffectExecutionPlan::StartNewSession {
                previous_session_id: prepared.previous_session_id.clone(),
                session_id: prepared.id.clone(),
                session_dir: prepared.session_dir.clone(),
            })
        }
    }
}
