//! Pure Session model-role target resolution and change planning (ADR 0005).
//!
//! Chat roles (`mind`, `drone`, `special_circumstances`) resolve into an
//! explicit provider, model id, and thinking level for a Session. `sub_mind`
//! has no Session. No filesystem, network, process, clock, or keychain I/O
//! happens here.

use tessik_contract::{
    ModelRole, ModelRoleAssignments, ModelRoleOverrides, Provider, RoleAssignment, ThinkingLevel,
};

use crate::model_roles::{ModelRoleValidationError, resolve_model_roles, validate_chat_assignment};

/// Chat roles that own a Session, used to select a resolved assignment without
/// naming a stand-in role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatRole {
    Mind,
    Drone,
    SpecialCircumstances,
}

impl ChatRole {
    /// Refuse `sub_mind` once for every Session-target entry point.
    fn from_model_role(role: ModelRole) -> Result<Self, SessionTargetError> {
        match role {
            ModelRole::Mind => Ok(Self::Mind),
            ModelRole::Drone => Ok(Self::Drone),
            ModelRole::SpecialCircumstances => Ok(Self::SpecialCircumstances),
            ModelRole::SubMind => Err(SessionTargetError::SubMindHasNoSession),
        }
    }

    fn assignment(self, assignments: &ModelRoleAssignments) -> &RoleAssignment {
        match self {
            Self::Mind => &assignments.mind,
            Self::Drone => &assignments.drone,
            Self::SpecialCircumstances => &assignments.special_circumstances,
        }
    }
}

/// Explicit provider, model, and thinking level for one chat Session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTarget {
    pub provider: Provider,
    pub model_id: String,
    pub thinking_level: ThinkingLevel,
}

/// Refusal for resolving or converting a Session model target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionTargetError {
    /// `sub_mind` is a bounded one-shot caller and owns no Session.
    SubMindHasNoSession,
    /// The role assignment failed existing role validation.
    InvalidAssignment(ModelRoleValidationError),
}

impl SessionTargetError {
    /// Human-readable, payload-free message for this refusal.
    pub fn message(self) -> &'static str {
        match self {
            Self::SubMindHasNoSession => "sub_mind has no Session",
            Self::InvalidAssignment(error) => error.message(),
        }
    }
}

impl std::fmt::Display for SessionTargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for SessionTargetError {}

impl SessionTarget {
    /// Convert a chat role assignment into an explicit Session target.
    pub fn from_role_assignment(
        role: ModelRole,
        assignment: &RoleAssignment,
    ) -> Result<Self, SessionTargetError> {
        ChatRole::from_model_role(role)?;
        validate_chat_assignment(assignment).map_err(SessionTargetError::InvalidAssignment)?;
        let thinking_level =
            assignment
                .thinking_level
                .ok_or(SessionTargetError::InvalidAssignment(
                    ModelRoleValidationError::ThinkingLevelRequired,
                ))?;
        Ok(Self {
            provider: assignment.provider,
            model_id: assignment.model_id.clone(),
            thinking_level,
        })
    }
}

/// Resolve a role's effective assignment into an explicit chat Session target.
pub fn resolve_session_target(
    role: ModelRole,
    overrides: &ModelRoleOverrides,
) -> Result<SessionTarget, SessionTargetError> {
    let chat_role = ChatRole::from_model_role(role)?;
    let assignments =
        resolve_model_roles(overrides).map_err(SessionTargetError::InvalidAssignment)?;
    SessionTarget::from_role_assignment(role, chat_role.assignment(&assignments))
}

/// How a running Session must change to reach a desired model target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoleChangePlan {
    /// Current and desired targets are identical.
    NoChange,
    /// Same provider; only the model id changed.
    SetModel { target: SessionTarget },
    /// Same provider; only the thinking level changed.
    SetThinkingLevel { target: SessionTarget },
    /// Same provider; both model id and thinking level changed.
    SetModelAndThinking { target: SessionTarget },
    /// Provider changed; the Session must dispose and respawn.
    RespawnProvider { target: SessionTarget },
}

/// Plan the change from a running Session target to a desired target.
pub fn plan_role_change(current: &SessionTarget, desired: &SessionTarget) -> RoleChangePlan {
    if current.provider != desired.provider {
        return RoleChangePlan::RespawnProvider {
            target: desired.clone(),
        };
    }
    let model_changed = current.model_id != desired.model_id;
    let thinking_changed = current.thinking_level != desired.thinking_level;
    match (model_changed, thinking_changed) {
        (true, true) => RoleChangePlan::SetModelAndThinking {
            target: desired.clone(),
        },
        (true, false) => RoleChangePlan::SetModel {
            target: desired.clone(),
        },
        (false, true) => RoleChangePlan::SetThinkingLevel {
            target: desired.clone(),
        },
        (false, false) => RoleChangePlan::NoChange,
    }
}
