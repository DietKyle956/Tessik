//! Offline verification and maintenance for the pinned OMP manifest.
//!
//! `cargo xtask omp-manifest --check` verifies `resources/omp/manifest.json`
//! through the shared strict parser in `tessik-agent` and checks the SHA-256 of
//! any staged target binaries under `resources/omp/<target>/`. It never
//! performs network access and never writes files.
//!
//! `cargo xtask omp-manifest --update --version <version> --assets-dir <dir>`
//! rewrites the manifest deterministically from local standalone release
//! assets. Local assets compute each target hash offline; no HTTP client is
//! linked into xtask.

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use tessik_agent::omp::{
    OMP_MANIFEST_PATH, OmpCapabilities, OmpManifest, OmpManifestError, OmpTarget,
    SUPPORTED_TARGETS, sha256_file, sha256_hex,
};

/// Base download URL for pinned OMP standalone release assets.
pub const OMP_RELEASE_DOWNLOAD_BASE: &str = "https://github.com/can1357/oh-my-pi/releases/download";

/// Repository-relative directory containing the manifest and staged binaries.
const OMP_RESOURCE_DIR: &str = "resources/omp";

/// Name of the staged binary inside `resources/omp/<target>/`.
const UNIX_BINARY_NAME: &str = "omp";
/// Name of the staged Windows binary inside `resources/omp/<target>/`.
const WINDOWS_BINARY_NAME: &str = "omp.exe";

/// Release asset filename for a supported target triple.
pub fn release_asset_name(target: &str) -> Option<&'static str> {
    match target {
        "aarch64-apple-darwin" => Some("omp-darwin-arm64"),
        "aarch64-unknown-linux-gnu" => Some("omp-linux-arm64"),
        "x86_64-apple-darwin" => Some("omp-darwin-x64"),
        "x86_64-pc-windows-msvc" => Some("omp-windows-x64.exe"),
        "x86_64-unknown-linux-gnu" => Some("omp-linux-x64"),
        _ => None,
    }
}

/// Staged binary filename for a supported target triple.
pub fn staged_binary_name(target: &str) -> &'static str {
    if target == "x86_64-pc-windows-msvc" {
        WINDOWS_BINARY_NAME
    } else {
        UNIX_BINARY_NAME
    }
}

/// Verification status of one staged target binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinaryStatus {
    /// Binary exists at `path` and its SHA-256 matches the manifest pin.
    Verified {
        /// Location of the staged binary.
        path: PathBuf,
    },
    /// No binary is staged at `path`.
    Absent {
        /// Expected location of the staged binary.
        path: PathBuf,
    },
}

/// Verification result for one target entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetReport {
    /// Supported target triple.
    pub target: String,
    /// Staged binary verification status.
    pub binary: BinaryStatus,
}

/// Result of verifying the pinned OMP manifest and any staged binaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestReport {
    /// Pinned OMP version.
    pub version: String,
    /// Pinned OMP RPC protocol version.
    pub protocol: u32,
    /// Whether the pinned binary supports native mid-turn steering.
    pub native_mid_turn_steering: bool,
    /// Per-target verification results in sorted target order.
    pub targets: Vec<TargetReport>,
}

impl ManifestReport {
    /// Render a deterministic human-readable report for stdout.
    pub fn render(&self) -> String {
        let mut rendered = format!(
            "omp-manifest: version {} (protocol {}, native_mid_turn_steering={})\n",
            self.version, self.protocol, self.native_mid_turn_steering
        );
        for target in &self.targets {
            match &target.binary {
                BinaryStatus::Verified { path } => rendered.push_str(&format!(
                    "omp-manifest: {}: checksum verified ({})\n",
                    target.target,
                    path.display()
                )),
                BinaryStatus::Absent { path } => rendered.push_str(&format!(
                    "omp-manifest: {}: binary absent ({})\n",
                    target.target,
                    path.display()
                )),
            }
        }
        rendered
    }
}

/// Failure while verifying or maintaining the pinned OMP manifest.
#[derive(Debug)]
pub enum OmpManifestCheckError {
    /// The shared strict manifest parser rejected the manifest.
    Manifest(OmpManifestError),
    /// A filesystem operation failed.
    Io {
        /// Path being read or written.
        path: PathBuf,
        /// Operation that failed.
        operation: &'static str,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// A staged target binary did not match its pinned SHA-256.
    ChecksumMismatch {
        /// Target whose binary mismatched.
        target: String,
        /// Location of the staged binary.
        path: PathBuf,
        /// SHA-256 pinned in the manifest.
        expected: String,
        /// SHA-256 computed from the staged binary.
        actual: String,
    },
    /// A release asset could not be read from the injected/local source.
    ReleaseAsset {
        /// Target whose asset is missing.
        target: String,
        /// Expected release asset filename.
        asset: String,
        /// Source diagnostic.
        message: String,
    },
}

impl fmt::Display for OmpManifestCheckError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Manifest(error) => write!(formatter, "{error}"),
            Self::Io {
                path,
                operation,
                source,
            } => write!(
                formatter,
                "failed to {operation} {}: {source}",
                path.display()
            ),
            Self::ChecksumMismatch {
                target,
                path,
                expected,
                actual,
            } => write!(
                formatter,
                "OMP target `{target}` binary checksum mismatch at {}: expected {expected}, got {actual}",
                path.display()
            ),
            Self::ReleaseAsset {
                target,
                asset,
                message,
            } => write!(
                formatter,
                "failed to read release asset `{asset}` for OMP target `{target}`: {message}"
            ),
        }
    }
}

impl std::error::Error for OmpManifestCheckError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Manifest(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<OmpManifestError> for OmpManifestCheckError {
    fn from(error: OmpManifestError) -> Self {
        Self::Manifest(error)
    }
}

/// Verify the pinned manifest and any staged target binaries under `repo_root`.
///
/// Reads only. Never performs network access and never writes files. Missing
/// staged binaries are reported as [`BinaryStatus::Absent`]; a present binary
/// whose SHA-256 does not match the manifest is an error.
pub fn verify_manifest(repo_root: &Path) -> Result<ManifestReport, OmpManifestCheckError> {
    let manifest = OmpManifest::load_from(&repo_root.join(OMP_MANIFEST_PATH))?;

    let mut targets = Vec::with_capacity(manifest.targets.len());
    for (target, entry) in &manifest.targets {
        let path = repo_root
            .join(OMP_RESOURCE_DIR)
            .join(target)
            .join(staged_binary_name(target));
        let binary = match sha256_file(&path) {
            Ok(actual) => {
                if actual != entry.sha256 {
                    return Err(OmpManifestCheckError::ChecksumMismatch {
                        target: target.clone(),
                        path,
                        expected: entry.sha256.clone(),
                        actual,
                    });
                }
                BinaryStatus::Verified { path }
            }
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                BinaryStatus::Absent { path }
            }
            Err(source) => {
                return Err(OmpManifestCheckError::Io {
                    path,
                    operation: "read staged binary",
                    source,
                });
            }
        };
        targets.push(TargetReport {
            target: target.clone(),
            binary,
        });
    }

    Ok(ManifestReport {
        version: manifest.version.clone(),
        protocol: manifest.protocol,
        native_mid_turn_steering: manifest.capabilities.native_mid_turn_steering,
        targets,
    })
}

/// Source of pinned standalone release asset bytes for one target.
///
/// Tests inject an in-memory source; the CLI reads a local release-assets
/// directory via [`DirectoryAssetSource`].
pub trait ReleaseAssetSource {
    /// Read the named asset.
    fn read_asset(&self, asset_name: &str) -> Result<Vec<u8>, String>;
}

/// Local directory of standalone release assets named by [`release_asset_name`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryAssetSource {
    directory: PathBuf,
}

impl DirectoryAssetSource {
    /// Create a source rooted at `directory`.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }
}

impl ReleaseAssetSource for DirectoryAssetSource {
    fn read_asset(&self, asset_name: &str) -> Result<Vec<u8>, String> {
        let path = self.directory.join(asset_name);
        fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))
    }
}

/// Release metadata used to render a pinned manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseSpec {
    /// Pinned OMP version, without the `omp/` prefix.
    pub version: String,
    /// OMP RPC protocol version pinned with the binary.
    pub protocol: u32,
    /// Capability flags probed for the pinned binary.
    pub capabilities: OmpCapabilities,
}

/// Maintenance operation request for [`update_manifest`].
pub struct ManifestUpdate {
    /// Pinned OMP version, without the `omp/` prefix.
    pub version: String,
    /// Source supplying one local standalone asset per supported target.
    pub assets_source: Box<dyn ReleaseAssetSource>,
}

/// Build deterministic manifest JSON from release metadata and asset bytes.
///
/// The output is validated through [`OmpManifest::parse_json`] before being
/// returned. Targets are serialized in sorted target order and the canonical
/// schema field order (`version`, `protocol`, `targets`, `capabilities`).
pub fn build_manifest_from_release(
    spec: &ReleaseSpec,
    source: &dyn ReleaseAssetSource,
) -> Result<String, OmpManifestCheckError> {
    let mut targets = std::collections::BTreeMap::new();
    for target in SUPPORTED_TARGETS {
        let asset = release_asset_name(target)
            .expect("every supported target has a standalone release asset name");
        let bytes =
            source
                .read_asset(asset)
                .map_err(|message| OmpManifestCheckError::ReleaseAsset {
                    target: target.to_string(),
                    asset: asset.to_string(),
                    message,
                })?;
        targets.insert(
            target.to_string(),
            OmpTarget {
                url: format!("{OMP_RELEASE_DOWNLOAD_BASE}/v{}/{}", spec.version, asset),
                sha256: sha256_hex(&bytes),
            },
        );
    }
    let manifest = OmpManifest {
        version: spec.version.clone(),
        protocol: spec.protocol,
        targets,
        capabilities: spec.capabilities.clone(),
    };
    let rendered = render_manifest(&manifest);
    OmpManifest::parse_json(&rendered)?;
    Ok(rendered)
}

/// Render a validated manifest with canonical field order, pretty 2-space JSON,
/// and a trailing newline.
pub fn render_manifest(manifest: &OmpManifest) -> String {
    let mut rendered =
        serde_json::to_string_pretty(manifest).expect("OmpManifest always serializes to JSON");
    rendered.push('\n');
    rendered
}

/// Record the probed native mid-turn steering capability in the pinned manifest.
///
/// Loads `resources/omp/manifest.json` through the strict shared parser, updates
/// only `capabilities.native_mid_turn_steering`, and rewrites the manifest
/// deterministically with the version, protocol, and all target pins preserved.
/// A malformed or missing manifest fails closed with a typed error before any
/// file is touched. The rendered manifest is validated before an atomic write,
/// so a failure never leaves a partial file behind.
pub fn record_probed_capability(
    repo_root: &Path,
    native_mid_turn_steering: bool,
) -> Result<OmpManifest, OmpManifestCheckError> {
    let manifest_path = repo_root.join(OMP_MANIFEST_PATH);
    let existing = OmpManifest::load_from(&manifest_path)?;
    let updated = OmpManifest {
        version: existing.version,
        protocol: existing.protocol,
        targets: existing.targets,
        capabilities: OmpCapabilities {
            native_mid_turn_steering,
        },
    };
    let rendered = render_manifest(&updated);
    let validated = OmpManifest::parse_json(&rendered)?;
    write_manifest_file(&manifest_path, &rendered)?;
    Ok(validated)
}

/// Rewrite `resources/omp/manifest.json` deterministically from local assets.
///
/// When a manifest already exists, its protocol and capability flags are
/// preserved; a malformed existing manifest fails closed. When it is absent,
/// protocol `1` and `native_mid_turn_steering: true` are used. The new manifest
/// is fully rendered and validated before the file is written, so a missing
/// asset or invalid version leaves the existing file untouched.
pub fn update_manifest(
    repo_root: &Path,
    update: &ManifestUpdate,
) -> Result<OmpManifest, OmpManifestCheckError> {
    let manifest_path = repo_root.join(OMP_MANIFEST_PATH);
    let existing = if manifest_path.exists() {
        Some(OmpManifest::load_from(&manifest_path)?)
    } else {
        None
    };
    let (protocol, capabilities) = match existing {
        Some(manifest) => (manifest.protocol, manifest.capabilities),
        None => (
            1,
            OmpCapabilities {
                native_mid_turn_steering: true,
            },
        ),
    };
    let spec = ReleaseSpec {
        version: update.version.clone(),
        protocol,
        capabilities,
    };
    let rendered = build_manifest_from_release(&spec, update.assets_source.as_ref())?;
    let manifest = OmpManifest::parse_json(&rendered)?;
    write_manifest_file(&manifest_path, &rendered)?;
    Ok(manifest)
}

const MANIFEST_WRITE_OPERATIONS: AtomicWriteOperations = AtomicWriteOperations {
    create_directory: "create directory",
    create_temp: "create temporary manifest",
    write: "write temporary manifest",
    sync: "sync temporary manifest",
    persist: "write",
};

/// Sanitized operation labels for [`write_atomic_file`] failures.
pub(crate) struct AtomicWriteOperations {
    pub(crate) create_directory: &'static str,
    pub(crate) create_temp: &'static str,
    pub(crate) write: &'static str,
    pub(crate) sync: &'static str,
    pub(crate) persist: &'static str,
}

/// Failure from [`write_atomic_file`] carrying the target path and operation.
pub(crate) struct AtomicWriteError {
    pub(crate) path: PathBuf,
    pub(crate) operation: &'static str,
    pub(crate) source: io::Error,
}

/// Atomically write `contents` to `path` through a same-directory temporary
/// file, fsyncing before rename.
///
/// Creates `parent` when needed, writes the temporary file, syncs it, and
/// atomically renames it over `path`. The temporary file is owner-only
/// (`0600` on Unix) and the rename preserves that mode. Appends a newline when
/// `trailing_newline` is set.
pub(crate) fn write_atomic_file(
    path: &Path,
    parent: &Path,
    contents: &str,
    trailing_newline: bool,
    operations: AtomicWriteOperations,
) -> Result<(), AtomicWriteError> {
    let make_error = |operation: &'static str, source: io::Error| AtomicWriteError {
        path: path.to_path_buf(),
        operation,
        source,
    };
    fs::create_dir_all(parent).map_err(|source| make_error(operations.create_directory, source))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|source| make_error(operations.create_temp, source))?;
    temp.write_all(contents.as_bytes())
        .and_then(|()| {
            if trailing_newline {
                temp.write_all(b"\n")
            } else {
                Ok(())
            }
        })
        .map_err(|source| make_error(operations.write, source))?;
    temp.as_file()
        .sync_all()
        .map_err(|source| make_error(operations.sync, source))?;
    temp.persist(path)
        .map_err(|error| make_error(operations.persist, error.error))?;
    Ok(())
}

/// Write a rendered manifest atomically through a same-directory temporary file.
fn write_manifest_file(path: &Path, rendered: &str) -> Result<(), OmpManifestCheckError> {
    let parent = path.parent().ok_or_else(|| OmpManifestCheckError::Io {
        path: path.to_path_buf(),
        operation: "resolve parent directory",
        source: io::Error::other("manifest path has no parent directory"),
    })?;
    write_atomic_file(path, parent, rendered, false, MANIFEST_WRITE_OPERATIONS).map_err(|error| {
        OmpManifestCheckError::Io {
            path: error.path,
            operation: error.operation,
            source: error.source,
        }
    })
}
