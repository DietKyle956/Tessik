//! Isolated OMP Session launch, environment sanitization, key handoff, strict
//! per-Session config overlay, and the unused extra-extension hook seam
//! (ADR 0004, 0005, 0007, 0011).
//!
//! A [`PreparedSession`] owns the per-Session directory tree and files on
//! disk; a [`LaunchPlan`] turns it into a sanitized [`std::process::Command`]
//! and, at spawn time, loads only the selected provider key from the keychain
//! and injects it into the child environment. Provider key values never live
//! in a prepared session, launch plan, file, argument vector, or error.

pub mod command;
pub mod environment;
pub mod hook;
pub mod overlay;
pub mod profile;
pub mod resume;
pub mod session;

pub use command::LaunchPlan;
pub use environment::{ALLOWED_AMBIENT_ENV_KEYS, HostEnvironment, build_child_environment};
pub use hook::{ExtraExtensionHook, LaunchContext, NO_EXTRA_EXTENSION_HOOK, NoExtraExtensionHook};
pub use overlay::{MARKETPLACE_AUTO_UPDATE_OFF, SessionOverlay};
pub use profile::{
    CompactionSettings, DRONE_BUILTIN_TOOLS, DRONE_TOOL_ARGS, MIND_TOOL_ARGS, SessionLiveness,
    SessionModel, SessionProfile,
};
pub use resume::{
    NativeFileRefError, NativeFileStatus, ResumeStamp, ResumeStampError, StoredResumeState,
    classify_renewal, compute_resume_stamp, inspect_native_session_file,
    resolve_native_session_file, stored_native_file_ref,
};
pub use session::{
    PreparedSession, SessionPaths, SessionRequest, append_transcript_event,
    append_transcript_events, is_persisted_transcript_event, prepare_session,
    prepare_session_for_dir_key, validate_session_id,
};

use std::fmt;
use std::io::ErrorKind;
use std::path::PathBuf;

use tessik_contract::Provider;
use tessik_core::SessionLedgerError;
use tessik_core::keychain::KeychainError;

use crate::rpc::error::RpcFailure;
use crate::session::SessionClockError;

/// Typed failure from Session preparation, environment construction, launch
/// planning, or spawn.
///
/// No variant stores or formats a provider key value, delivery environment
/// value, or other secret. `Debug` and `Display` are safe to log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchError {
    /// The Session id is not a single safe path component.
    InvalidSessionId,
    /// The selected provider cannot serve an OMP Session.
    UnsupportedProvider(Provider),
    /// The model id is empty or contains whitespace or control characters.
    InvalidModel,
    /// The thinking level is not in the closed contract set.
    InvalidThinkingLevel,
    /// A Mind Session was given a Drone working directory.
    UnexpectedDroneCwd,
    /// A Drone Session was not given a working directory.
    MissingDroneCwd,
    /// A base path is relative or otherwise malformed.
    InvalidPath { path: PathBuf, reason: &'static str },
    /// A Drone working directory is relative, missing, or not a directory.
    InvalidCwd { path: PathBuf, reason: &'static str },
    /// A managed path is a symlink, wrong type, or wrong owner.
    UnsafePath { path: PathBuf, reason: &'static str },
    /// A managed file or directory could not be enforced to its owner-only mode.
    InsecureMode { path: PathBuf, mode: u32 },
    /// A normalized Session event could not be serialized as transcript JSON.
    TranscriptSerialization,
    /// Owner-only file permissions cannot be enforced on this platform.
    OwnerOnlyUnsupported,
    /// A managed filesystem operation failed.
    Io {
        operation: &'static str,
        path: PathBuf,
        kind: ErrorKind,
    },
    /// A delivery environment entry is malformed.
    InvalidDeliveryEnv { name: String, reason: &'static str },
    /// A host git identity value is malformed.
    InvalidHostEnvironment {
        name: &'static str,
        reason: &'static str,
    },
    /// A delivery environment entry names a forbidden or unsafe variable.
    ForbiddenDeliveryEnv { name: String },
    /// The extra-extension hook failed; its message is deliberately discarded
    /// so untrusted hook text cannot leak into diagnostics.
    HookFailed,
    /// The extra-extension hook returned a forbidden launch argument.
    ForbiddenArgument,
    /// The provider key value would have appeared in the argument vector.
    SecretInArguments,
    /// The keychain has no key for the selected provider.
    MissingProviderKey { provider: Provider },
    /// The OS keychain is unavailable.
    KeychainUnavailable { provider: Provider },
    /// The keychain returned another typed failure.
    KeychainFailure {
        provider: Provider,
        error: KeychainError,
    },
    /// Spawning or wiring the child RPC connection failed.
    Rpc(RpcFailure),
    /// Computing the Session resume stamp failed.
    ResumeStamp(ResumeStampError),
    /// A Session ledger read, open, or renewal failed.
    SessionLedger(SessionLedgerError),
    /// A native Session file reference could not be resolved or normalized.
    NativeFileRef(NativeFileRefError),
    /// The persisted Session row is closed and cannot be reused.
    SessionRowClosed,
    /// A fresh renewal launch did not create a distinct native Session file.
    NativeFileNotRenewed,
    /// A prepared fresh Session generation does not match the Session it was
    /// activated on.
    PreparedSessionMismatch,
    /// Reading the current time from the Session clock failed.
    Clock(SessionClockError),
}

impl fmt::Display for LaunchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSessionId => formatter.write_str("invalid session id"),
            Self::UnsupportedProvider(provider) => write!(
                formatter,
                "provider `{}` cannot launch an OMP session",
                SessionModel::provider_cli_id_for(*provider)
            ),
            Self::InvalidModel => formatter.write_str("invalid session model id"),
            Self::InvalidThinkingLevel => formatter.write_str("invalid session thinking level"),
            Self::UnexpectedDroneCwd => {
                formatter.write_str("drone working directory is not allowed for a Mind session")
            }
            Self::MissingDroneCwd => {
                formatter.write_str("drone working directory is required for a Drone session")
            }
            Self::InvalidPath { path, reason } => {
                write!(formatter, "invalid path {}: {reason}", path.display())
            }
            Self::InvalidCwd { path, reason } => {
                write!(
                    formatter,
                    "invalid Drone working directory {}: {reason}",
                    path.display()
                )
            }
            Self::UnsafePath { path, reason } => {
                write!(formatter, "unsafe path {}: {reason}", path.display())
            }
            Self::InsecureMode { path, mode } => write!(
                formatter,
                "path {} has insecure mode {mode:04o}",
                path.display()
            ),
            Self::TranscriptSerialization => {
                formatter.write_str("failed to serialize transcript event")
            }
            Self::OwnerOnlyUnsupported => {
                formatter.write_str("owner-only file permissions are unsupported on this platform")
            }
            Self::Io {
                operation,
                path,
                kind,
            } => write!(
                formatter,
                "failed to {operation} {}: {kind:?}",
                path.display()
            ),
            Self::InvalidDeliveryEnv { name, reason } => {
                write!(
                    formatter,
                    "invalid delivery environment variable `{name}`: {reason}"
                )
            }
            Self::InvalidHostEnvironment { name, reason } => {
                write!(
                    formatter,
                    "invalid host environment variable `{name}`: {reason}"
                )
            }
            Self::ForbiddenDeliveryEnv { name } => {
                write!(
                    formatter,
                    "delivery environment variable `{name}` is forbidden"
                )
            }
            Self::HookFailed => formatter.write_str("extra-extension hook failed"),
            Self::ForbiddenArgument => {
                formatter.write_str("extra-extension hook returned a forbidden launch argument")
            }
            Self::SecretInArguments => {
                formatter.write_str("refusing to launch: a secret value would appear in arguments")
            }
            Self::MissingProviderKey { provider } => write!(
                formatter,
                "missing keychain key for provider `{}`",
                SessionModel::provider_cli_id_for(*provider)
            ),
            Self::KeychainUnavailable { provider } => write!(
                formatter,
                "keychain unavailable for provider `{}`",
                SessionModel::provider_cli_id_for(*provider)
            ),
            Self::KeychainFailure { provider, error } => write!(
                formatter,
                "keychain error for provider `{}`: {error}",
                SessionModel::provider_cli_id_for(*provider)
            ),
            Self::Rpc(failure) => write!(formatter, "failed to spawn OMP child: {failure}"),
            Self::ResumeStamp(error) => {
                write!(formatter, "invalid session resume stamp: {error}")
            }
            Self::SessionLedger(error) => write!(formatter, "session ledger failure: {error}"),
            Self::NativeFileRef(error) => {
                write!(formatter, "native session file reference failure: {error}")
            }
            Self::SessionRowClosed => formatter.write_str("session row is closed"),
            Self::NativeFileNotRenewed => {
                formatter.write_str("renewed session did not create a new native session file")
            }
            Self::PreparedSessionMismatch => {
                formatter.write_str("prepared session does not match this session")
            }
            Self::Clock(error) => write!(formatter, "session clock failure: {error}"),
        }
    }
}

impl std::error::Error for LaunchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::KeychainFailure { error, .. } => Some(error),
            Self::Rpc(failure) => Some(failure),
            Self::ResumeStamp(error) => Some(error),
            Self::SessionLedger(error) => Some(error),
            Self::NativeFileRef(error) => Some(error),
            Self::Clock(error) => Some(error),
            _ => None,
        }
    }
}

impl LaunchError {
    /// Provider whose missing or unavailable key makes this an
    /// authentication-missing condition, excluding other keychain failures.
    pub fn auth_missing_provider(&self) -> Option<Provider> {
        match self {
            Self::MissingProviderKey { provider } | Self::KeychainUnavailable { provider } => {
                Some(*provider)
            }
            _ => None,
        }
    }
}
