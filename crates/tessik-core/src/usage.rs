//! Usage ledger identifiers and input validation (ADR 0005).
//!
//! Pure domain logic: no filesystem, network, process, keychain, or ambient
//! I/O. Id generation follows the same domain-layer UUIDv7 convention as the
//! other entity id generators.

use tessik_contract::{ModelRole, Provider, SessionUsage};
use uuid::Uuid;

use crate::model_roles::{ModelRoleValidationError, validate_model_id};

/// Generate a new usage ledger row identifier as a lowercase UUIDv7 string.
pub fn new_usage_record_id() -> String {
    Uuid::now_v7().to_string()
}

/// One usage ledger row to record (ADR 0005).
///
/// OMP rows set `session_id` and `message_id`; reserved `sub_mind` rows keep
/// both `None`. `purpose` is only valid for `sub_mind` rows. Token counts and
/// costs come from the reported [`SessionUsage`]; absent cost, reasoning, and
/// context values stay `None` and are never defaulted to zero, so a measured
/// zero stays distinguishable from an absent value.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordUsageInput {
    /// Session the assistant message belongs to; absent for Sub-Mind rows.
    pub session_id: Option<String>,
    /// Normalized assistant message id; absent for Sub-Mind rows.
    pub message_id: Option<String>,
    /// Project scope recorded when the caller has it.
    pub project_id: Option<String>,
    /// Task scope recorded when the caller has it.
    pub task_id: Option<String>,
    /// Drone scope recorded when the caller has it.
    pub drone_id: Option<String>,
    /// Model role the usage is attributed to.
    pub role: ModelRole,
    /// Sub-Mind typed-question purpose; absent for every other row.
    pub purpose: Option<String>,
    /// Provider that served the request.
    pub provider: Provider,
    /// Model id that served the request.
    pub model_id: String,
    /// Measured token counts and reported costs.
    pub usage: SessionUsage,
    /// Row creation timestamp in UTC epoch milliseconds.
    pub created_at_ms: i64,
}

/// Validation failure for one usage record input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageRecordValidationError {
    /// A reference field was empty.
    EmptyReference,
    /// A reference field contained control characters.
    ControlCharacterReference,
    /// Only one of the session id and message id was set.
    MismatchedSessionMessage,
    /// A `sub_mind` row carried a Session or message reference.
    SubMindSessionReference,
    /// An OMP chat row lacked its Session and message references.
    OmpRoleMissingSessionReference,
    /// `purpose` is reserved for `sub_mind` rows.
    PurposeOutsideSubMind,
    /// A `sub_mind` row recorded a provider other than `local_jev`.
    SubMindProviderRequired,
    /// An OMP chat row recorded a non-chat provider.
    ChatProviderRequired,
    /// The model id was empty.
    EmptyModelId,
    /// The model id exceeded [`crate::model_roles::MAX_MODEL_ID_BYTES`].
    OversizedModelId,
    /// The model id contained whitespace or control characters.
    InvalidModelId,
    /// A cost was negative or not a finite number.
    InvalidCost,
    /// The creation timestamp was negative.
    NegativeTimestamp,
}

impl UsageRecordValidationError {
    /// Stable sanitized message for this validation failure.
    pub fn message(self) -> &'static str {
        match self {
            Self::EmptyReference => "reference must not be empty",
            Self::ControlCharacterReference => "reference must not contain control characters",
            Self::MismatchedSessionMessage => {
                "session id and message id must both be set or both be absent"
            }
            Self::SubMindSessionReference => "sub_mind rows must not carry Session references",
            Self::OmpRoleMissingSessionReference => {
                "OMP usage rows require Session and message references"
            }
            Self::PurposeOutsideSubMind => "purpose is reserved for sub_mind rows",
            Self::SubMindProviderRequired => "sub_mind requires provider local_jev",
            Self::ChatProviderRequired => "chat model roles require provider deepseek or zai",
            Self::EmptyModelId => "modelId must not be empty",
            Self::OversizedModelId => "modelId must be at most 128 bytes",
            Self::InvalidModelId => "modelId must not contain whitespace or control characters",
            Self::InvalidCost => "costs must be non-negative finite numbers",
            Self::NegativeTimestamp => "timestamp must not be negative",
        }
    }
}

impl std::fmt::Display for UsageRecordValidationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for UsageRecordValidationError {}

/// Validate one usage record input before persistence.
///
/// Enforces the ADR 0005 ledger shape: OMP chat rows set both `session_id`
/// and `message_id` and attribute a chat provider; reserved `sub_mind` rows
/// keep both references absent, attribute `local_jev`, and may carry a
/// typed-question `purpose`. Costs must be non-negative and finite; absent
/// costs, reasoning, and context stay absent rather than being guessed.
pub fn validate_usage_record_input(
    input: &RecordUsageInput,
) -> Result<(), UsageRecordValidationError> {
    match (&input.session_id, &input.message_id) {
        (Some(session_id), Some(message_id)) => {
            validate_usage_reference(session_id)?;
            validate_usage_reference(message_id)?;
            if input.role == ModelRole::SubMind {
                return Err(UsageRecordValidationError::SubMindSessionReference);
            }
        }
        (None, None) => {
            if input.role != ModelRole::SubMind {
                return Err(UsageRecordValidationError::OmpRoleMissingSessionReference);
            }
        }
        _ => return Err(UsageRecordValidationError::MismatchedSessionMessage),
    }
    match input.role {
        ModelRole::SubMind => {
            if input.provider != Provider::LocalJev {
                return Err(UsageRecordValidationError::SubMindProviderRequired);
            }
        }
        ModelRole::Mind | ModelRole::Drone | ModelRole::SpecialCircumstances => {
            if !input.provider.is_chat() {
                return Err(UsageRecordValidationError::ChatProviderRequired);
            }
        }
    }
    if let Some(purpose) = &input.purpose {
        if input.role != ModelRole::SubMind {
            return Err(UsageRecordValidationError::PurposeOutsideSubMind);
        }
        validate_usage_reference(purpose)?;
    }
    validate_usage_model_id(&input.model_id)?;
    validate_optional_reference(input.project_id.as_deref())?;
    validate_optional_reference(input.task_id.as_deref())?;
    validate_optional_reference(input.drone_id.as_deref())?;
    for cost in [
        input.usage.cost_input_usd,
        input.usage.cost_output_usd,
        input.usage.cost_cache_read_usd,
        input.usage.cost_cache_write_usd,
        input.usage.cost_total_usd,
    ] {
        if let Some(cost) = cost
            && (!cost.is_finite() || cost < 0.0)
        {
            return Err(UsageRecordValidationError::InvalidCost);
        }
    }
    if input.created_at_ms < 0 {
        return Err(UsageRecordValidationError::NegativeTimestamp);
    }
    Ok(())
}

/// Validate one usage reference value: non-empty and free of control
/// characters.
///
/// The store reuses this domain rule when reading ledger rows back and maps
/// any refusal to corruption.
pub fn validate_usage_reference(value: &str) -> Result<(), UsageRecordValidationError> {
    if value.is_empty() {
        return Err(UsageRecordValidationError::EmptyReference);
    }
    if value.chars().any(char::is_control) {
        return Err(UsageRecordValidationError::ControlCharacterReference);
    }
    Ok(())
}

fn validate_optional_reference(value: Option<&str>) -> Result<(), UsageRecordValidationError> {
    match value {
        Some(value) => validate_usage_reference(value),
        None => Ok(()),
    }
}

/// Validate the ledger row's model id through the shared model-role rule.
///
/// The model-id rule itself lives in [`crate::model_roles::validate_model_id`];
/// only the error mapping is usage-specific, so usage validation keeps its
/// own distinct messages.
fn validate_usage_model_id(model_id: &str) -> Result<(), UsageRecordValidationError> {
    validate_model_id(model_id).map_err(|error| match error {
        ModelRoleValidationError::EmptyModelId => UsageRecordValidationError::EmptyModelId,
        ModelRoleValidationError::OversizedModelId => UsageRecordValidationError::OversizedModelId,
        ModelRoleValidationError::InvalidModelId => UsageRecordValidationError::InvalidModelId,
        // validate_model_id only reports the three model-id failures above. The
        // remaining variants are listed exhaustively so a new
        // ModelRoleValidationError variant fails to compile here instead of being
        // silently folded into InvalidModelId.
        ModelRoleValidationError::UnknownRole
        | ModelRoleValidationError::UnknownProvider
        | ModelRoleValidationError::InvalidThinkingLevel
        | ModelRoleValidationError::SubMindOverrideForbidden
        | ModelRoleValidationError::ChatProviderRequired
        | ModelRoleValidationError::SubMindProviderRequired
        | ModelRoleValidationError::ThinkingLevelRequired
        | ModelRoleValidationError::ThinkingLevelNotAllowed
        | ModelRoleValidationError::MissingProvider
        | ModelRoleValidationError::MissingModelId
        | ModelRoleValidationError::MalformedOverrides
        | ModelRoleValidationError::MalformedAssignment => {
            UsageRecordValidationError::InvalidModelId
        }
    })
}
