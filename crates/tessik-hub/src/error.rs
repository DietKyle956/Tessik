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
    /// Filesystem or network I/O failed.
    Io {
        context: String,
        source: std::io::Error,
    },
    /// Token generation failed.
    TokenGeneration(String),
    /// The durable record store failed to open, operate, or close.
    Store(String),
}

impl HubError {
    /// Stable machine-readable error code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::AlreadyRunning => "already_running",
            Self::InvalidConfig(_) => "config_invalid",
            Self::UnsafePath { .. } => "unsafe_path",
            Self::Io { .. } => "io_error",
            Self::TokenGeneration(_) => "internal_error",
            Self::Store(_) => "store_error",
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
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::TokenGeneration(message) => f.write_str(message),
            Self::Store(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for HubError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
