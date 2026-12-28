//! Typed CLI errors with stable codes and secret-free messages.

use std::fmt;

use tessik_contract::{ErrorCode, ErrorEnvelope};

use crate::http;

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
    InvalidCommand,
    Conflict,
    KeychainUnavailable,
    KeychainFailure,
    InvalidResponse,
    InvalidProviderKey,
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
            Self::InvalidCommand => "invalid_command",
            Self::Conflict => "conflict",
            Self::KeychainUnavailable => "keychain_unavailable",
            Self::KeychainFailure => "keychain_failure",
            Self::InvalidResponse => "invalid_response",
            Self::InvalidProviderKey => "invalid_provider_key",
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
            Self::InvalidCommand => "command was refused",
            Self::Conflict => "command conflicted",
            Self::KeychainUnavailable => "OS keychain is unavailable",
            Self::KeychainFailure => "OS keychain operation failed",
            Self::InvalidResponse => "hub returned an invalid response",
            Self::InvalidProviderKey => "provider key must be a non-empty single line",
            Self::InvalidUsage => {
                "usage: tessik-cli status | settings roles get | settings roles set <role> <provider> [<model_id> [<thinking_level>]] | settings roles clear <role> | provider status | provider key save <provider> | provider key remove <provider> | provider key verify <provider> | card answer <card_id> <action_id>"
            }
        }
    }
}

/// Classify a non-2xx Hub response using only the status and typed error code.
///
/// Envelope messages and bodies are never echoed to the CLI surfaces.
pub(crate) fn classify_error(response: &http::Response) -> CliError {
    let code = serde_json::from_slice::<ErrorEnvelope>(&response.body)
        .ok()
        .map(|envelope| envelope.error.code);
    match (response.status, code) {
        (401, _) | (_, Some(ErrorCode::Unauthorized)) => CliError::AuthFailed,
        (403, _) | (_, Some(ErrorCode::Forbidden)) => CliError::HubForbidden,
        (426, _) | (_, Some(ErrorCode::ProtocolIncompatible)) => CliError::ProtocolIncompatible,
        (400, Some(ErrorCode::InvalidCommand)) => CliError::InvalidCommand,
        (409, Some(ErrorCode::Conflict)) => CliError::Conflict,
        (_, Some(ErrorCode::KeychainUnavailable)) => CliError::KeychainUnavailable,
        (_, Some(ErrorCode::KeychainFailure)) => CliError::KeychainFailure,
        _ => CliError::HubError,
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for CliError {}
