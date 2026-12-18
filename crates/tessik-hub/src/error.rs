//! Typed hub errors with stable codes and exit codes.
//!
//! Error messages never include tokens or other secret material.

use std::fmt;
use std::path::PathBuf;

/// Errors that can terminate hub startup or serving.
#[derive(Debug)]
pub enum HubError {
    /// Another hub process already holds the home lock.
    AlreadyRunning,
    /// Configuration is invalid or cannot be resolved.
    InvalidConfig(String),
    /// A managed path is a symlink or has the wrong file type.
    UnsafePath { path: PathBuf, reason: &'static str },
    /// Owner-only filesystem permission enforcement is unavailable.
    OwnerOnlyUnsupported,
    /// Filesystem or network I/O failed.
    Io {
        context: String,
        source: std::io::Error,
    },
    /// Token generation failed.
    TokenGeneration(String),
    /// The durable record store failed to open, operate, or close.
    Store(String),
    /// The database failed integrity verification or could not be opened.
    StoreCorrupt,
    /// The database schema version is newer than this binary supports.
    SchemaTooNew { found: u32, supported: u32 },
    /// An embedded database migration failed.
    MigrationFailed { version: u32 },
    /// Artifact input failed validation.
    ArtifactInvalid(&'static str),
    /// Artifact metadata or blob was not found.
    ArtifactNotFound(&'static str),
    /// Artifact content conflicts with immutable existing content.
    ArtifactConflict(&'static str),
    /// Artifact bytes failed integrity verification.
    ArtifactCorrupt(&'static str),
    /// An artifact storage path is a symlink or wrong file type.
    ArtifactUnsafePath,
    /// Artifact storage I/O failed.
    ArtifactIo {
        context: &'static str,
        source: std::io::Error,
    },
}

impl HubError {
    /// Stable machine-readable error code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::AlreadyRunning => "already_running",
            Self::InvalidConfig(_) => "config_invalid",
            Self::UnsafePath { .. } => "unsafe_path",
            Self::OwnerOnlyUnsupported => "owner_only_unsupported",
            Self::Io { .. } => "io_error",
            Self::TokenGeneration(_) => "internal_error",
            Self::Store(_) => "store_error",
            Self::StoreCorrupt => "store_corrupt",
            Self::SchemaTooNew { .. } => "schema_too_new",
            Self::MigrationFailed { .. } => "migration_failed",
            Self::ArtifactInvalid(_) => "artifact_invalid",
            Self::ArtifactNotFound(_) => "artifact_not_found",
            Self::ArtifactConflict(_) => "artifact_conflict",
            Self::ArtifactCorrupt(_) => "artifact_corrupt",
            Self::ArtifactUnsafePath => "artifact_unsafe_path",
            Self::ArtifactIo { .. } => "artifact_io",
        }
    }

    /// Process exit code associated with this error.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::AlreadyRunning => 2,
            _ => 1,
        }
    }

    /// Construct an I/O error with a safe, contextual message.
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

impl fmt::Display for HubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.code())?;
        match self {
            Self::AlreadyRunning => write!(f, "another hub instance is already running"),
            Self::InvalidConfig(message) => f.write_str(message),
            Self::UnsafePath { path, reason } => {
                write!(f, "{} is {}", path.display(), reason)
            }
            Self::OwnerOnlyUnsupported => {
                f.write_str("owner-only filesystem permission enforcement is unavailable")
            }
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::TokenGeneration(message) => f.write_str(message),
            Self::Store(message) => f.write_str(message),
            Self::StoreCorrupt => f.write_str("hub database failed integrity verification"),
            Self::SchemaTooNew { found, supported } => write!(
                f,
                "database schema version {found} is newer than supported version {supported}"
            ),
            Self::MigrationFailed { version } => {
                write!(f, "database migration to version {version} failed")
            }
            Self::ArtifactInvalid(message)
            | Self::ArtifactNotFound(message)
            | Self::ArtifactConflict(message)
            | Self::ArtifactCorrupt(message) => f.write_str(message),
            Self::ArtifactUnsafePath => {
                f.write_str("artifact storage path is a symlink or wrong file type")
            }
            Self::ArtifactIo { context, .. } => f.write_str(context),
        }
    }
}

impl std::error::Error for HubError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } | Self::ArtifactIo { source, .. } => Some(source),
            _ => None,
        }
    }
}
