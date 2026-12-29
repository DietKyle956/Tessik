//! Model role defaults, sparse override resolution, and validation (ADR 0005).
//!
//! Pure domain logic: no filesystem, network, process, clock, or keychain I/O.
//! Chat roles (`mind`, `drone`, `special_circumstances`) assign a chat provider
//! and a thinking level; `sub_mind` is reserved for the local JEV provider and
//! carries no thinking level.

use serde_json::Value;
use tessik_contract::{
    ModelRole, ModelRoleAssignments, ModelRoleOverrides, Provider, RoleAssignment, ThinkingLevel,
};

/// Maximum accepted model id length in bytes.
pub const MAX_MODEL_ID_BYTES: usize = 128;

const DEFAULT_DEEPSEEK_MODEL_ID: &str = "deepseek-v4-flash";
const DEFAULT_ZAI_MODEL_ID: &str = "glm-5.3-flashx";
const DEFAULT_SUB_MIND_MODEL_ID: &str = "jev-1.14";

/// Validation failure for a model role assignment or override set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelRoleValidationError {
    /// A raw override key named no known model role.
    UnknownRole,
    /// A provider value was absent or not one of the known providers.
    UnknownProvider,
    /// A thinking level was absent where required or not a known level.
    InvalidThinkingLevel,
    /// The model id was empty.
    EmptyModelId,
    /// The model id exceeded [`MAX_MODEL_ID_BYTES`].
    OversizedModelId,
    /// The model id was not a string or contained whitespace or control characters.
    InvalidModelId,
    /// V1 refuses any `sub_mind` override in stored raw `model_roles`.
    SubMindOverrideForbidden,
    /// A chat role was assigned the `local_jev` provider.
    ChatProviderRequired,
    /// The `sub_mind` role was assigned a provider other than `local_jev`.
    SubMindProviderRequired,
    /// A chat role omitted its thinking level.
    ThinkingLevelRequired,
    /// The `sub_mind` role supplied a thinking level.
    ThinkingLevelNotAllowed,
    /// A raw assignment omitted its provider field.
    MissingProvider,
    /// A raw assignment omitted its `modelId` field.
    MissingModelId,
    /// Raw `model_roles` was not a JSON object keyed by role names.
    MalformedOverrides,
    /// A raw role assignment value was not a JSON object.
    MalformedAssignment,
}

impl ModelRoleValidationError {
    /// Human-readable, payload-free message for this validation failure.
    pub fn message(self) -> &'static str {
        match self {
            Self::UnknownRole => "unknown model role",
            Self::UnknownProvider => "unknown model provider",
            Self::InvalidThinkingLevel => "invalid thinking level",
            Self::EmptyModelId => "modelId must not be empty",
            Self::OversizedModelId => "modelId must be at most 128 bytes",
            Self::InvalidModelId => {
                "modelId must be a string without whitespace or control characters"
            }
            Self::SubMindOverrideForbidden => "sub_mind overrides are not supported in V1",
            Self::ChatProviderRequired => "chat model roles require provider deepseek or zai",
            Self::SubMindProviderRequired => "sub_mind requires provider local_jev",
            Self::ThinkingLevelRequired => "chat model roles require a thinking level",
            Self::ThinkingLevelNotAllowed => "sub_mind does not accept a thinking level",
            Self::MissingProvider => "provider is required",
            Self::MissingModelId => "modelId is required",
            Self::MalformedOverrides => {
                "model role overrides must be a JSON object of role assignments"
            }
            Self::MalformedAssignment => "model role assignment must be a JSON object",
        }
    }
}

impl std::fmt::Display for ModelRoleValidationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ModelRoleValidationError {}

/// Built-in assignment for one role, including the reserved `sub_mind` default.
pub fn default_role_assignment(role: ModelRole) -> RoleAssignment {
    match role {
        ModelRole::Mind | ModelRole::Drone => chat_assignment(
            Provider::Deepseek,
            DEFAULT_DEEPSEEK_MODEL_ID,
            ThinkingLevel::High,
        ),
        ModelRole::SpecialCircumstances => {
            chat_assignment(Provider::Zai, DEFAULT_ZAI_MODEL_ID, ThinkingLevel::High)
        }
        ModelRole::SubMind => sub_mind_assignment(),
    }
}

/// Default chat assignment used when a chat role is re-pinned to `provider`.
///
/// `local_jev` is not a chat provider, so it yields `None`.
pub fn default_chat_assignment(provider: Provider) -> Option<RoleAssignment> {
    match provider {
        Provider::Deepseek => Some(chat_assignment(
            Provider::Deepseek,
            DEFAULT_DEEPSEEK_MODEL_ID,
            ThinkingLevel::High,
        )),
        Provider::Zai => Some(chat_assignment(
            Provider::Zai,
            DEFAULT_ZAI_MODEL_ID,
            ThinkingLevel::High,
        )),
        Provider::LocalJev => None,
    }
}

/// Explicitly re-pin one role to a provider's built-in default assignment.
///
/// Chat roles accept only chat providers; `sub_mind` accepts only `local_jev`
/// and keeps its reserved model with no thinking level.
pub fn repin_role_assignment(
    role: ModelRole,
    provider: Provider,
) -> Result<RoleAssignment, ModelRoleValidationError> {
    match role {
        ModelRole::Mind | ModelRole::Drone | ModelRole::SpecialCircumstances => {
            default_chat_assignment(provider).ok_or(ModelRoleValidationError::ChatProviderRequired)
        }
        ModelRole::SubMind => match provider {
            Provider::LocalJev => Ok(sub_mind_assignment()),
            Provider::Deepseek | Provider::Zai => {
                Err(ModelRoleValidationError::SubMindProviderRequired)
            }
        },
    }
}

/// Validate a chat role assignment against the shared chat provider, thinking
/// level, and model id rules.
///
/// Role-neutral: every chat role (`mind`, `drone`, `special_circumstances`)
/// uses the same rules.
pub fn validate_chat_assignment(
    assignment: &RoleAssignment,
) -> Result<(), ModelRoleValidationError> {
    if !assignment.provider.is_chat() {
        return Err(ModelRoleValidationError::ChatProviderRequired);
    }
    if assignment.thinking_level.is_none() {
        return Err(ModelRoleValidationError::ThinkingLevelRequired);
    }
    validate_model_id(&assignment.model_id)
}

/// Validate one role assignment against its role's provider and thinking rules.
pub fn validate_role_assignment(
    role: ModelRole,
    assignment: &RoleAssignment,
) -> Result<(), ModelRoleValidationError> {
    match role {
        ModelRole::Mind | ModelRole::Drone | ModelRole::SpecialCircumstances => {
            validate_chat_assignment(assignment)
        }
        ModelRole::SubMind => {
            if assignment.provider != Provider::LocalJev {
                return Err(ModelRoleValidationError::SubMindProviderRequired);
            }
            if assignment.thinking_level.is_some() {
                return Err(ModelRoleValidationError::ThinkingLevelNotAllowed);
            }
            validate_model_id(&assignment.model_id)
        }
    }
}

/// Validate a `set_role_override` command at the wire boundary.
///
/// Parses raw role, provider, and thinking-level strings into typed values.
/// `sub_mind` overrides are forbidden in V1. A missing model id or thinking
/// level falls back to the provider's default chat model and `high`.
pub fn validate_role_override(
    role: &str,
    provider: &str,
    model_id: Option<&str>,
    thinking_level: Option<&str>,
) -> Result<(ModelRole, RoleAssignment), ModelRoleValidationError> {
    let role = parse_chat_override_role(role)?;
    let provider = Provider::parse(provider).ok_or(ModelRoleValidationError::UnknownProvider)?;
    let default_assignment =
        default_chat_assignment(provider).ok_or(ModelRoleValidationError::ChatProviderRequired)?;
    let model_id = match model_id {
        Some(model_id) => {
            validate_model_id(model_id)?;
            model_id.to_string()
        }
        None => default_assignment.model_id,
    };
    let thinking_level = match thinking_level {
        Some(thinking_level) => ThinkingLevel::parse(thinking_level)
            .ok_or(ModelRoleValidationError::InvalidThinkingLevel)?,
        None => ThinkingLevel::High,
    };
    Ok((role, chat_assignment(provider, &model_id, thinking_level)))
}

/// Validate a `clear_role_override` command's role at the wire boundary.
///
/// Parses the raw role string and refuses `sub_mind`, which has no V1
/// overrides.
pub fn validate_role_override_role(role: &str) -> Result<ModelRole, ModelRoleValidationError> {
    parse_chat_override_role(role)
}

fn parse_chat_override_role(role: &str) -> Result<ModelRole, ModelRoleValidationError> {
    let role = ModelRole::parse(role).ok_or(ModelRoleValidationError::UnknownRole)?;
    if role == ModelRole::SubMind {
        return Err(ModelRoleValidationError::SubMindOverrideForbidden);
    }
    Ok(role)
}

/// Validate every present override in a sparse override set.
pub fn validate_model_role_overrides(
    overrides: &ModelRoleOverrides,
) -> Result<(), ModelRoleValidationError> {
    if let Some(assignment) = &overrides.mind {
        validate_role_assignment(ModelRole::Mind, assignment)?;
    }
    if let Some(assignment) = &overrides.drone {
        validate_role_assignment(ModelRole::Drone, assignment)?;
    }
    if let Some(assignment) = &overrides.special_circumstances {
        validate_role_assignment(ModelRole::SpecialCircumstances, assignment)?;
    }
    Ok(())
}

/// Parse stored raw `model_roles` JSON into sparse chat-role overrides.
///
/// Unknown fields inside an assignment are ignored like wire decoding;
/// unknown role keys, unknown providers, invalid thinking levels, and any V1
/// `sub_mind` override are refused with typed errors.
pub fn parse_model_role_overrides(
    raw: Option<&Value>,
) -> Result<ModelRoleOverrides, ModelRoleValidationError> {
    let Some(raw) = raw else {
        return Ok(ModelRoleOverrides::default());
    };
    let object = raw
        .as_object()
        .ok_or(ModelRoleValidationError::MalformedOverrides)?;
    let mut overrides = ModelRoleOverrides::default();
    for (key, value) in object {
        let role = ModelRole::parse(key.as_str()).ok_or(ModelRoleValidationError::UnknownRole)?;
        let slot = match role {
            ModelRole::Mind => &mut overrides.mind,
            ModelRole::Drone => &mut overrides.drone,
            ModelRole::SpecialCircumstances => &mut overrides.special_circumstances,
            ModelRole::SubMind => return Err(ModelRoleValidationError::SubMindOverrideForbidden),
        };
        let assignment = parse_assignment(value)?;
        validate_role_assignment(role, &assignment)?;
        *slot = Some(assignment);
    }
    validate_model_role_overrides(&overrides)?;
    Ok(overrides)
}

/// Resolve sparse overrides over built-in defaults into active chat role assignments.
pub fn resolve_model_roles(
    overrides: &ModelRoleOverrides,
) -> Result<ModelRoleAssignments, ModelRoleValidationError> {
    validate_model_role_overrides(overrides)?;
    Ok(ModelRoleAssignments {
        mind: overrides
            .mind
            .clone()
            .unwrap_or_else(|| default_role_assignment(ModelRole::Mind)),
        drone: overrides
            .drone
            .clone()
            .unwrap_or_else(|| default_role_assignment(ModelRole::Drone)),
        special_circumstances: overrides
            .special_circumstances
            .clone()
            .unwrap_or_else(|| default_role_assignment(ModelRole::SpecialCircumstances)),
    })
}

fn parse_assignment(value: &Value) -> Result<RoleAssignment, ModelRoleValidationError> {
    let object = value
        .as_object()
        .ok_or(ModelRoleValidationError::MalformedAssignment)?;
    let provider = object
        .get("provider")
        .ok_or(ModelRoleValidationError::MissingProvider)?
        .as_str()
        .and_then(Provider::parse)
        .ok_or(ModelRoleValidationError::UnknownProvider)?;
    let model_id = object
        .get("modelId")
        .ok_or(ModelRoleValidationError::MissingModelId)?
        .as_str()
        .ok_or(ModelRoleValidationError::InvalidModelId)?
        .to_string();
    validate_model_id(&model_id)?;
    let thinking_level = match object.get("thinkingLevel") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .and_then(ThinkingLevel::parse)
                .ok_or(ModelRoleValidationError::InvalidThinkingLevel)?,
        ),
    };
    Ok(RoleAssignment {
        provider,
        model_id,
        thinking_level,
    })
}

/// Validate a model id: non-empty, at most [`MAX_MODEL_ID_BYTES`] bytes, and
/// free of whitespace and control characters.
///
/// Shared by role assignments and usage ledger rows; callers map the typed
/// error into their own validation vocabulary.
pub fn validate_model_id(model_id: &str) -> Result<(), ModelRoleValidationError> {
    if model_id.is_empty() {
        return Err(ModelRoleValidationError::EmptyModelId);
    }
    if model_id.len() > MAX_MODEL_ID_BYTES {
        return Err(ModelRoleValidationError::OversizedModelId);
    }
    if model_id
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(ModelRoleValidationError::InvalidModelId);
    }
    Ok(())
}

fn chat_assignment(
    provider: Provider,
    model_id: &str,
    thinking_level: ThinkingLevel,
) -> RoleAssignment {
    RoleAssignment {
        provider,
        model_id: model_id.to_string(),
        thinking_level: Some(thinking_level),
    }
}

fn sub_mind_assignment() -> RoleAssignment {
    RoleAssignment {
        provider: Provider::LocalJev,
        model_id: DEFAULT_SUB_MIND_MODEL_ID.to_string(),
        thinking_level: None,
    }
}
