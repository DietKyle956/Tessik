//! Owner-only startup probe cache keyed by the raw manifest SHA-256.
//!
//! Entries live at `<TESSIK_HOME>/omp/probe-<sha256>.json` (`0600`) under
//! `0700` directories. Reads refuse symlinks, wrong owners, and wrong modes;
//! malformed JSON or entries that do not match the loaded manifest are treated
//! as cache misses. Writes install through a same-directory `create_new`
//! temporary file, fsync, and atomic rename.

use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::omp::manifest::{LoadedOmpManifest, OmpCapabilities};
use crate::omp::owner_only::{self, OwnerOnlyError};

/// Cached successful startup probe outcome for one manifest SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeCacheEntry {
    /// Raw manifest SHA-256 the outcome was verified against.
    pub manifest_sha256: String,
    /// Verified pinned OMP version.
    pub omp_version: String,
    /// Capability flags from the pinned manifest.
    pub capabilities: OmpCapabilities,
}

/// Typed startup probe cache failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeCacheError {
    /// A cache key is not exactly 64 lowercase hexadecimal characters.
    InvalidManifestSha256,
    /// `TESSIK_HOME` is relative or contains a NUL byte.
    InvalidHomePath { reason: &'static str },
    /// Owner-only file permissions cannot be enforced on this platform.
    OwnerOnlyUnsupported,
    /// A cache path is a symlink, wrong type, or wrong owner.
    UnsafePath { path: PathBuf, reason: &'static str },
    /// A cache file or parent directory has an insecure mode.
    InsecureMode { path: PathBuf, mode: u32 },
    /// A cache filesystem operation failed.
    Io {
        operation: &'static str,
        path: PathBuf,
        kind: ErrorKind,
    },
    /// A cache entry could not be encoded as JSON.
    Encode,
}

impl fmt::Display for ProbeCacheError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidManifestSha256 => {
                formatter.write_str("probe cache key is not 64 lowercase hexadecimal characters")
            }
            Self::InvalidHomePath { reason } => {
                write!(formatter, "invalid probe cache home path: {reason}")
            }
            Self::OwnerOnlyUnsupported => {
                formatter.write_str("owner-only file permissions are unsupported on this platform")
            }
            Self::UnsafePath { path, reason } => {
                write!(
                    formatter,
                    "unsafe probe cache path {}: {reason}",
                    path.display()
                )
            }
            Self::InsecureMode { path, mode } => write!(
                formatter,
                "probe cache path {} has insecure mode {mode:04o}",
                path.display()
            ),
            Self::Io {
                operation,
                path,
                kind,
            } => write!(
                formatter,
                "failed to {operation} probe cache {}: {kind:?}",
                path.display()
            ),
            Self::Encode => formatter.write_str("failed to encode probe cache entry"),
        }
    }
}

impl std::error::Error for ProbeCacheError {}

impl From<OwnerOnlyError> for ProbeCacheError {
    fn from(error: OwnerOnlyError) -> Self {
        match error {
            OwnerOnlyError::InvalidPath { reason } => Self::InvalidHomePath { reason },
            OwnerOnlyError::OwnerOnlyUnsupported => Self::OwnerOnlyUnsupported,
            OwnerOnlyError::UnsafePath { path, reason } => Self::UnsafePath { path, reason },
            OwnerOnlyError::InsecureMode { path, mode } => Self::InsecureMode { path, mode },
            OwnerOnlyError::Io {
                operation,
                path,
                kind,
            } => Self::Io {
                operation,
                path,
                kind,
            },
        }
    }
}

/// Return whether `value` is exactly 64 lowercase hexadecimal characters.
pub(crate) fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Derive the owner-only cache path for one manifest SHA-256.
pub fn probe_cache_path(
    tessik_home: &Path,
    manifest_sha256: &str,
) -> Result<PathBuf, ProbeCacheError> {
    if !is_valid_sha256_hex(manifest_sha256) {
        return Err(ProbeCacheError::InvalidManifestSha256);
    }
    owner_only::validate_absolute_path(tessik_home)?;
    Ok(tessik_home
        .join("omp")
        .join(format!("probe-{manifest_sha256}.json")))
}

/// Read and validate the cached probe outcome for a loaded manifest.
///
/// Missing cache state, corrupt JSON, or an entry whose SHA, version, or
/// capabilities do not match the loaded manifest return `Ok(None)`. Unsafe
/// filesystem state (symlink, wrong owner, wrong mode, wrong type) returns a
/// typed [`ProbeCacheError`].
pub fn read_probe_cache(
    tessik_home: &Path,
    loaded: &LoadedOmpManifest,
) -> Result<Option<ProbeCacheEntry>, ProbeCacheError> {
    let path = probe_cache_path(tessik_home, &loaded.sha256)?;
    let omp_dir = tessik_home.join("omp");
    if !owner_only::ensure_owned_dir(tessik_home, false)? {
        return Ok(None);
    }
    if !owner_only::ensure_owned_dir(&omp_dir, false)? {
        return Ok(None);
    }
    let Some(bytes) = owner_only::read_owner_only_file(&path)? else {
        return Ok(None);
    };
    let Ok(entry) = serde_json::from_slice::<ProbeCacheEntry>(&bytes) else {
        return Ok(None);
    };
    if entry.manifest_sha256 != loaded.sha256
        || entry.omp_version != loaded.manifest.version
        || entry.capabilities != loaded.manifest.capabilities
    {
        return Ok(None);
    }
    Ok(Some(entry))
}

/// Atomically store an owner-only cached probe outcome.
pub fn write_probe_cache(
    tessik_home: &Path,
    entry: &ProbeCacheEntry,
) -> Result<(), ProbeCacheError> {
    let path = probe_cache_path(tessik_home, &entry.manifest_sha256)?;
    let omp_dir = tessik_home.join("omp");
    owner_only::ensure_owned_dir(tessik_home, true)?;
    owner_only::ensure_owned_dir(&omp_dir, true)?;
    let mut bytes = serde_json::to_vec(entry).map_err(|_| ProbeCacheError::Encode)?;
    bytes.push(b'\n');
    owner_only::atomic_write_owner_only(&path, &bytes)?;
    Ok(())
}
