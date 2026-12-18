//! Typed CLI errors with stable codes and secret-free messages.

use std::fmt;

/// Typed failure surfaced by the CLI process boundary.
///
/// Errors never carry tokens, request headers, response bodies, or raw
/// `hub.json` contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliError {
    HubJsonMissing,
    HubJsonInvalid,
    HubUnreachable,
    AuthFailed,
    HubForbidden,
    ProtocolIncompatible,
    HubError,
    InvalidResponse,
    InvalidUsage,
}

impl CliError {
    /// Stable snake_case error code printed before the message.
    pub fn code(self) -> &'static str {
        match self {
            Self::HubJsonMissing => "hub_json_missing",
            Self::HubJsonInvalid => "hub_json_invalid",
            Self::HubUnreachable => "hub_unreachable",
            Self::AuthFailed => "auth_failed",
            Self::HubForbidden => "hub_forbidden",
            Self::ProtocolIncompatible => "protocol_incompatible",
            Self::HubError => "hub_error",
            Self::InvalidResponse => "invalid_response",
            Self::InvalidUsage => "invalid_usage",
        }
    }

    /// Safe, static human-readable message.
    pub fn message(self) -> &'static str {
        match self {
            Self::HubJsonMissing => "hub.json was not found",
            Self::HubJsonInvalid => "hub.json is invalid",
            Self::HubUnreachable => "hub could not be reached",
            Self::AuthFailed => "authentication failed",
            Self::HubForbidden => "hub forbade the request",
            Self::ProtocolIncompatible => "hub protocol is incompatible",
            Self::HubError => "hub returned an error",
            Self::InvalidResponse => "hub returned an invalid response",
            Self::InvalidUsage => "usage: tessik-cli status",
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for CliError {}
