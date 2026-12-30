//! Typed CLI errors with stable codes and secret-free messages.
//!
//! Domain refusals may carry the contract envelope's safe structured
//! details (repository id, branch, repo-relative path, field); those tokens
//! render beside the static message. Envelope messages, request bodies,
//! tokens, headers, and filesystem paths are never echoed.

use std::fmt;

use tessik_contract::{ErrorCode, ErrorDetails, ErrorEnvelope};

use crate::http;

/// Typed failure surfaced by the CLI process boundary.
///
/// Errors never carry tokens, request headers, response bodies, or raw
/// `hub.json` contents. The payload variants hold only the optional safe
/// `ErrorDetails` slot from a refusal envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    HubJsonMissing,
    HubJsonInvalid,
    HubUnreachable,
    AuthFailed,
    HubForbidden,
    ProtocolIncompatible,
    HubError,
    /// A domain validation refusal, optionally tagged with the refused field.
    InvalidCommand {
        details: Option<ErrorDetails>,
    },
    /// A command id or state collision, optionally tagged with safe details.
    Conflict {
        details: Option<ErrorDetails>,
    },
    /// The addressed resource does not exist, e.g. an unknown Project id.
    NotFound {
        details: Option<ErrorDetails>,
    },
    /// An enumerated mutation targeted the locked personal Project.
    PersonalProjectLocked {
        details: Option<ErrorDetails>,
    },
    /// A Repository branch required by the command does not exist.
    MissingBranch {
        details: Option<Box<ErrorDetails>>,
    },
    KeychainUnavailable,
    KeychainFailure,
    InvalidResponse,
    InvalidProviderKey,
    InvalidUsage,
}

impl CliError {
    /// Stable snake_case error code printed before the message.
    pub fn code(&self) -> &'static str {
        match self {
            Self::HubJsonMissing => "hub_json_missing",
            Self::HubJsonInvalid => "hub_json_invalid",
            Self::HubUnreachable => "hub_unreachable",
            Self::AuthFailed => "auth_failed",
            Self::HubForbidden => "hub_forbidden",
            Self::ProtocolIncompatible => "protocol_incompatible",
            Self::HubError => "hub_error",
            Self::InvalidCommand { .. } => "invalid_command",
            Self::Conflict { .. } => "conflict",
            Self::NotFound { .. } => "not_found",
            Self::PersonalProjectLocked { .. } => "personal_project_locked",
            Self::MissingBranch { .. } => "missing_branch",
            Self::KeychainUnavailable => "keychain_unavailable",
            Self::KeychainFailure => "keychain_failure",
            Self::InvalidResponse => "invalid_response",
            Self::InvalidProviderKey => "invalid_provider_key",
            Self::InvalidUsage => "invalid_usage",
        }
    }

    /// Safe, static human-readable message.
    pub fn message(&self) -> &'static str {
        match self {
            Self::HubJsonMissing => "hub.json was not found",
            Self::HubJsonInvalid => "hub.json is invalid",
            Self::HubUnreachable => "hub could not be reached",
            Self::AuthFailed => "authentication failed",
            Self::HubForbidden => "hub forbade the request",
            Self::ProtocolIncompatible => "hub protocol is incompatible",
            Self::HubError => "hub returned an error",
            Self::InvalidCommand { .. } => "command was refused",
            Self::Conflict { .. } => "command conflicted",
            Self::NotFound { .. } => "resource was not found",
            Self::PersonalProjectLocked { .. } => "personal project settings are locked",
            Self::MissingBranch { .. } => "repository branch does not exist",
            Self::KeychainUnavailable => "OS keychain is unavailable",
            Self::KeychainFailure => "OS keychain operation failed",
            Self::InvalidResponse => "hub returned an invalid response",
            Self::InvalidProviderKey => "provider key must be a non-empty single line",
            Self::InvalidUsage => {
                "usage: tessik-cli status | settings roles get | settings roles set <role> <provider> [<model_id> [<thinking_level>]] | settings roles clear <role> | provider status | provider key save <provider> | provider key remove <provider> | provider key verify <provider> | card answer <card_id> <action_id> | project list | project create <key> <name> [<autonomy>] | project show <project_id> | project update <project_id> <name> [<autonomy>] | project set-curved-binding <project_id> <curved_base_url> <curved_project_key> | project clear-curved-binding <project_id> | repo list | repo add <project_id> <name> <local_path> [<options_json>] | repo show <repo_id> | repo update <repo_id> <options_json> | repo remove <repo_id> | project set-default-repo <project_id> [<repo_id>]"
            }
        }
    }
}

/// Classify a non-2xx Hub response using only the status and typed error code.
///
/// Envelope messages and bodies are never echoed to the CLI surfaces. Only
/// the safe structured `details` slot travels beside the typed code for
/// domain refusals.
pub(crate) fn classify_error(response: &http::Response) -> CliError {
    let envelope = serde_json::from_slice::<ErrorEnvelope>(&response.body).ok();
    let code = envelope
        .as_ref()
        .map(|envelope| envelope.error.code.clone());
    let details = envelope.and_then(|envelope| envelope.error.details);
    match (response.status, code) {
        (401, _) | (_, Some(ErrorCode::Unauthorized)) => CliError::AuthFailed,
        (403, _) | (_, Some(ErrorCode::Forbidden)) => CliError::HubForbidden,
        (426, _) | (_, Some(ErrorCode::ProtocolIncompatible)) => CliError::ProtocolIncompatible,
        (400, Some(ErrorCode::InvalidCommand)) => CliError::InvalidCommand { details },
        (_, Some(ErrorCode::PersonalProjectLocked)) => CliError::PersonalProjectLocked { details },
        (_, Some(ErrorCode::MissingBranch)) => CliError::MissingBranch {
            details: details.map(Box::new),
        },
        (409, Some(ErrorCode::Conflict)) => CliError::Conflict { details },
        (_, Some(ErrorCode::KeychainUnavailable)) => CliError::KeychainUnavailable,
        (_, Some(ErrorCode::KeychainFailure)) => CliError::KeychainFailure,
        (404, _) | (_, Some(ErrorCode::NotFound)) => CliError::NotFound { details },
        _ => CliError::HubError,
    }
}

/// Render the safe detail slots as one fixed-order bracket suffix.
///
/// Slots appear only when present, in the order repoId, branch, path, field.
fn detail_suffix(details: Option<&ErrorDetails>) -> String {
    let Some(details) = details else {
        return String::new();
    };
    let mut tokens = Vec::with_capacity(4);
    if let Some(repo_id) = details.repo_id.as_deref() {
        tokens.push(format!("repoId={repo_id}"));
    }
    if let Some(branch) = details.branch.as_deref() {
        tokens.push(format!("branch={branch}"));
    }
    if let Some(path) = details.path.as_deref() {
        tokens.push(format!("path={path}"));
    }
    if let Some(field) = details.field.as_deref() {
        tokens.push(format!("field={field}"));
    }
    if tokens.is_empty() {
        String::new()
    } else {
        format!(" [{}]", tokens.join(" "))
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let suffix = match self {
            Self::InvalidCommand { details }
            | Self::Conflict { details }
            | Self::NotFound { details }
            | Self::PersonalProjectLocked { details } => detail_suffix(details.as_ref()),
            Self::MissingBranch { details } => detail_suffix(details.as_deref()),
            _ => String::new(),
        };
        write!(formatter, "{}: {}{suffix}", self.code(), self.message())
    }
}

impl std::error::Error for CliError {}
