//! Model role assignments, provider status, and thinking levels (ADR 0005).
//!
//! Role and provider wire values are snake_case strings and structs use
//! camelCase fields. Absent optional thinking levels and overrides stay absent
//! on the wire rather than being defaulted.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use typeshare::typeshare;

use crate::Provider;

/// Fixed model role slot (ADR 0005).
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelRole {
    /// Mind's persistent OMP Session.
    Mind,
    /// Drone OMP Sessions carrying out build and do work.
    Drone,
    /// Independent reviewer role dispatched to review another Drone.
    SpecialCircumstances,
    /// Bounded one-shot decision role.
    SubMind,
}

impl ModelRole {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mind => "mind",
            Self::Drone => "drone",
            Self::SpecialCircumstances => "special_circumstances",
            Self::SubMind => "sub_mind",
        }
    }

    /// Parse a canonical wire label, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "mind" => Some(Self::Mind),
            "drone" => Some(Self::Drone),
            "special_circumstances" => Some(Self::SpecialCircumstances),
            "sub_mind" => Some(Self::SubMind),
            _ => None,
        }
    }
}

impl FromStr for ModelRole {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown model role: {value}"))
    }
}

/// Reasoning effort level requested from a chat provider (ADR 0005).
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingLevel {
    /// Reasoning disabled.
    Off,
    /// Minimal reasoning effort.
    Minimal,
    /// Low reasoning effort.
    Low,
    /// Medium reasoning effort.
    Medium,
    /// High reasoning effort.
    High,
    /// Extra-high reasoning effort.
    Xhigh,
    /// Maximum reasoning effort.
    Max,
    /// Provider-selected reasoning effort.
    Auto,
}

impl ThinkingLevel {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
            Self::Auto => "auto",
        }
    }

    /// Parse a canonical wire label, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "off" => Some(Self::Off),
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" => Some(Self::Xhigh),
            "max" => Some(Self::Max),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

impl FromStr for ThinkingLevel {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown thinking level: {value}"))
    }
}

/// Last recorded verification result for a provider key (ADR 0005).
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderVerification {
    /// Provider accepted the saved key.
    Verified,
    /// Provider rejected the saved key.
    Rejected,
    /// Key verification was not conclusive.
    Unverified,
}

impl ProviderVerification {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Rejected => "rejected",
            Self::Unverified => "unverified",
        }
    }

    /// Parse a canonical wire label, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "verified" => Some(Self::Verified),
            "rejected" => Some(Self::Rejected),
            "unverified" => Some(Self::Unverified),
            _ => None,
        }
    }
}

impl FromStr for ProviderVerification {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown provider verification: {value}"))
    }
}

/// Assignment of one model role to a provider model and thinking level.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleAssignment {
    /// Provider serving this role.
    pub provider: Provider,
    /// Provider model id.
    pub model_id: String,
    /// Thinking level for chat roles; absent for `sub_mind`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
}

/// View-safe provider key status (ADR 0005).
///
/// Key values never appear on the wire; `configured` is derived from keychain
/// presence and `verification` is the last recorded verification result.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStatus {
    /// Provider described by this status entry.
    pub provider: Provider,
    /// Whether a key is present in the OS keychain.
    pub configured: bool,
    /// Last recorded verification result.
    pub verification: ProviderVerification,
}

/// Resolved assignments for the chat model roles.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRoleAssignments {
    /// Mind role assignment.
    pub mind: RoleAssignment,
    /// Drone role assignment.
    pub drone: RoleAssignment,
    /// Independent reviewer role assignment.
    pub special_circumstances: RoleAssignment,
}

/// Sparse per-role overrides stored in Record settings.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRoleOverrides {
    /// Mind override when the Citizen changed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mind: Option<RoleAssignment>,
    /// Drone override when the Citizen changed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drone: Option<RoleAssignment>,
    /// Reviewer override when the Citizen changed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub special_circumstances: Option<RoleAssignment>,
}
