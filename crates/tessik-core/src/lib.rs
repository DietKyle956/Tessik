//! Pure domain layer of Tessik.
//!
//! `tessik-core` owns domain types, validation, transition gates,
//! derived-state queries, classification, prompt/tool catalogs, host-tool
//! gates, and policy. It stays pure and clock-injected: no filesystem,
//! network, process, keychain, or ambient time/ID I/O. `tessik-store`
//! executes validated commands and queries; `tessik-hub` owns transport and
//! process concerns (ADR 0001, 0002, 0004, 0005, 0007, 0008, 0012).
//!
mod artifact;
mod bridge_generated;
mod card;
pub mod card_body;
pub mod card_effect;
pub mod cutoff;
pub mod egress;
mod frame;
mod host_tool;
pub mod keychain;
pub mod model_roles;
mod project;
pub mod provider_keys;
pub mod recovery_card;
pub mod redaction;
mod repository;
pub mod retry;
pub mod reviewer;
pub mod secret;
mod session;
pub mod session_roles;
pub mod sub_mind;
pub mod usage;

#[cfg(any(test, feature = "test-support"))]
pub use keychain::test_support::MemoryKeychain;
pub use provider_keys::{
    ANTHROPIC_VERSION, ANTHROPIC_VERSION_HEADER, MAX_DISCARDED_BODY_BYTES, MAX_PROVIDER_KEY_BYTES,
    PROVIDER_KEY_ACCOUNTS, ProviderKeyError, VERIFICATION_FOLLOWS_REDIRECTS, VERIFICATION_TIMEOUT,
    VERIFICATION_USES_PROXY_OVERRIDE, VERIFICATION_VALIDATES_CERTIFICATES, VerificationRequest,
    VerificationTransportFailure, provider_key_account, provider_status_for, validate_provider_key,
    validate_verification_url, verification_for_result, verification_for_status,
    verification_for_transport_failure,
};
pub use recovery_card::{
    ProviderConflictCardError, ProviderConflictCardInput, RecoveryCardInput, other_chat_provider,
    provider_conflict_card_authoring, provider_display_name, recovery_card_authoring,
};
pub use redaction::{REDACTED, Redactor, redact_and_cap, redact_patterns};
pub use retry::{
    NETWORK_TRANSIENT_RETRY_DELAY_MS, RecoveryPath, RetryPlan, RetryState, plan_retry,
    recovery_path,
};
pub use reviewer::{ReviewerProviderConflict, reviewer_provider_conflict};
pub use secret::Secret;

pub use artifact::{
    Artifact, ArtifactLink, ArtifactValidationError, NewArtifact, new_artifact_id,
    validate_artifact, validate_artifact_link,
};
pub use bridge_generated::{FRAME_BRIDGE_SCRIPT, FRAME_BRIDGE_SHA256};
pub use card::{
    CardActionSource, CardAnswerPlan, CardAnswerView, CardAuthorScope, CardIds, CardReplyView,
    CardResolutionError, CardRevisionChange, CardRevisionPlan, CardRevisionView,
    CardValidationError, CardWithdrawView, EmittedCard, NewCard, NewCardRevision,
    card_actions_reference_cutoff, card_effect_cutoff_id, emit_card, emit_card_from_json,
    frame_action_ids, is_card_unread, new_card_id, new_card_ids, new_card_message_id,
    new_card_resolution_id, new_card_revision_id, new_wake_id, parse_card_authoring_json,
    plan_card_answer, plan_card_author_reply, plan_card_withdraw, project_check_facts, revise_card,
    validate_card_answers, validate_card_evidence, validate_card_message_body, validate_check_fact,
    validate_resolution_result,
};
pub use card_body::{CardBodyAnalysis, card_body_script_hashes, validate_card_body};
pub use card_effect::{
    CardEffectExecutionPlan, CardEffectHostFacts, CardEffectPlanOutcome, PreparedNewSession,
    build_new_session_renewal, normalize_effect_error_message, plan_card_effect,
};
pub use cutoff::{
    CutoffFields, OMP_ERROR_AUTH_FAILED, OMP_ERROR_CLASS, OMP_ERROR_CONTEXT_OVERFLOW,
    OMP_ERROR_OAUTH_EXPIRY, OMP_ERROR_TIMEOUT, OMP_ERROR_TRANSIENT, OMP_ERROR_USAGE_LIMIT,
    ProviderKeyState, classify_pre_request_key_state, classify_turn_cutoff, new_turn_cutoff_id,
};
pub use frame::{
    AssembledDocument, FRAME_FONT_CONTENT_TYPE, FRAME_FONT_NAME_MAX_BYTES,
    FRAME_HEADER_CORS_ALLOW_ORIGIN, FRAME_HEADER_NOSNIFF, FRAME_HOST_STYLESHEET,
    FRAME_RUNTIME_BRIDGE_URL, FRAME_RUNTIME_CONTENT_TYPE, FramePolicyError, FrameSchemeResource,
    FrameSchemeResponse, assemble_data_document, assemble_scripted_document, csp_sha256_source,
    frame_csp, parent_app_csp, resolve_tessik_frame_request,
};
pub use host_tool::{
    DRONE_HOST_TOOL_NAMES, HOST_TOOL_CALL_TIMEOUT, HostToolCall, HostToolHandler, HostToolRefusal,
    HostToolRefusalCode, HostToolScope, MAX_PENDING_HOST_TOOL_CALLS, ToolPolicy,
    authorize_host_tool_call, dispatch_host_tool,
};
pub use model_roles::{
    MAX_MODEL_ID_BYTES, ModelRoleValidationError, default_chat_assignment, default_role_assignment,
    parse_model_role_overrides, repin_role_assignment, resolve_model_roles,
    validate_chat_assignment, validate_model_role_overrides, validate_role_assignment,
    validate_role_override, validate_role_override_role,
};
pub use project::{
    PERSONAL_PROJECT_KEY, ProjectValidationError, ValidatedCurvedBinding, ValidatedNewProject,
    ValidatedProjectUpdate, new_project_id, normalize_curved_base_url, parse_autonomy_level,
    validate_clear_curved_binding, validate_create_project, validate_set_curved_binding,
    validate_update_project,
};
pub use repository::{
    MAX_CHECKS, MAX_REQUIRED_CHECKS, MAX_RISKY_PATHS, RepositoryValidationError,
    ValidatedNewRepository, ValidatedRepositoryUpdate, new_repository_id, validate_branch_name,
    validate_checks, validate_create_repository, validate_remove_repository,
    validate_required_checks, validate_risky_glob, validate_risky_paths,
    validate_set_project_default_repo, validate_update_repository,
};
pub use session::{
    OpenSessionRecord, RenewSessionCommittedEvent, RenewSessionOutcome, RenewSessionRecord,
    SessionLedger, SessionLedgerError, SessionRecord, SessionRowStatus, new_session_id,
    parse_session_kind, validate_open_session_record, validate_renew_session_record,
    validate_session_dir, validate_session_hash, validate_session_id, validate_session_record,
};
pub use session_roles::{
    RoleChangePlan, SessionTarget, SessionTargetError, plan_role_change, resolve_session_target,
};

pub use sub_mind::{SubMindCancel, SubMindFact, SubMindQuestion, answer_sub_mind};

pub use usage::{
    RecordUsageInput, UsageRecordValidationError, new_usage_record_id, validate_usage_record_input,
    validate_usage_reference,
};

/// Maximum HTTP request body size accepted by the Hub (1 MiB).
pub const MAX_HTTP_BODY_BYTES: usize = 1_048_576;
/// Default number of events returned by `GET /api/events`.
pub const DEFAULT_EVENTS_LIMIT: u32 = 100;
/// Maximum number of events returned by `GET /api/events`.
pub const MAX_EVENTS_LIMIT: u32 = 500;
/// Default number of Card thread messages returned by `GET /api/cards/:cardId/messages`.
pub const DEFAULT_CARD_MESSAGES_LIMIT: usize = 50;
/// Maximum number of Card thread messages returned by `GET /api/cards/:cardId/messages`.
pub const MAX_CARD_MESSAGES_LIMIT: usize = 200;

/// Returns whether a durable event type is visible in Activity.
///
/// Backed by the contract's single Activity-visible event set; unknown and
/// excluded event types stay durable but out of Activity.
pub fn is_activity_visible_event(event_type: &str) -> bool {
    tessik_contract::ACTIVITY_VISIBLE_EVENT_TYPES.contains(&event_type)
}
/// Maximum WebSocket inbound or outbound frame size (1 MiB).
pub const MAX_WS_FRAME_BYTES: usize = 1_048_576;
/// Maximum number of durable events written in one WebSocket replay batch.
pub const MAX_REPLAY_BATCH_EVENTS: usize = 256;
/// Maximum serialized bytes written in one WebSocket replay batch (1 MiB).
pub const MAX_REPLAY_BATCH_BYTES: usize = 1_048_576;
/// Maximum concurrent ephemeral stream subscriptions per WebSocket connection.
pub const MAX_STREAM_SUBSCRIPTIONS: usize = 16;
/// WebSocket server ping interval in seconds.
pub const WS_PING_INTERVAL_SECONDS: u64 = 20;
/// Maximum consecutive missed pongs before the Hub closes a WebSocket.
pub const MAX_MISSED_PONGS: u32 = 2;
/// Grace period before unreferenced Artifact blobs are eligible for garbage collection (24 hours), in milliseconds.
pub const ARTIFACT_GC_GRACE_MS: i64 = 86_400_000;
/// Interval between periodic Artifact garbage-collection passes (1 hour), in milliseconds.
pub const ARTIFACT_GC_PERIOD_MS: u64 = 3_600_000;

/// Validation failure for an incoming baseline command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandValidationError {
    /// The command identifier was empty or whitespace-only.
    EmptyCommandId,
    /// The hub name was empty or whitespace-only.
    EmptyHubName,
}

impl CommandValidationError {
    /// Human-readable message for this validation failure.
    pub fn message(self) -> &'static str {
        match self {
            CommandValidationError::EmptyCommandId => "commandId must not be empty",
            CommandValidationError::EmptyHubName => "hub name must not be empty",
        }
    }
}

impl std::fmt::Display for CommandValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for CommandValidationError {}

/// Reject empty or whitespace-only command ids.
pub fn validate_command_id(command_id: &str) -> Result<(), CommandValidationError> {
    if command_id.trim().is_empty() {
        Err(CommandValidationError::EmptyCommandId)
    } else {
        Ok(())
    }
}

/// Reject empty or whitespace-only hub names.
pub fn validate_hub_name(hub_name: &str) -> Result<(), CommandValidationError> {
    if hub_name.trim().is_empty() {
        Err(CommandValidationError::EmptyHubName)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_limit_constants_match_documented_values() {
        assert_eq!(MAX_WS_FRAME_BYTES, 1_048_576);
        assert_eq!(MAX_REPLAY_BATCH_EVENTS, 256);
        assert_eq!(MAX_REPLAY_BATCH_BYTES, 1_048_576);
        assert_eq!(MAX_STREAM_SUBSCRIPTIONS, 16);
        assert_eq!(WS_PING_INTERVAL_SECONDS, 20);
        assert_eq!(MAX_MISSED_PONGS, 2);
    }

    #[test]
    fn baseline_limit_constants_match_documented_values() {
        assert_eq!(MAX_HTTP_BODY_BYTES, 1_048_576);
        assert_eq!(DEFAULT_EVENTS_LIMIT, 100);
        assert_eq!(MAX_EVENTS_LIMIT, 500);
    }

    #[test]
    fn artifact_gc_constants_match_documented_values() {
        assert_eq!(ARTIFACT_GC_GRACE_MS, 86_400_000);
        assert_eq!(ARTIFACT_GC_PERIOD_MS, 3_600_000);
    }
}
