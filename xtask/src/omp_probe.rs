//! Opt-in pinned-binary OMP contract probe orchestration and output
//! verification for `cargo xtask omp-probe` (ADR 0004, 0005).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use tessik_agent::omp::{
    ContractProbeError, ContractProbeOutcome, ContractProbeOutputError, ContractProbeReport,
    ContractProbeRequest, ContractProbeSkipReason, OMP_MANIFEST_PATH, OmpManifestError,
    current_target, load_manifest_file, omp_bin_env_override, run_contract_probe,
    serialize_contract_probe_report, verify_contract_probe_output,
};
use tessik_agent::rpc::limits::RpcLimits;

use crate::omp_manifest::{
    AtomicWriteOperations, ManifestReport, OmpManifestCheckError, record_probed_capability,
    staged_binary_name, verify_manifest, write_atomic_file,
};

const PROBE_OUTPUT_WRITE_OPERATIONS: AtomicWriteOperations = AtomicWriteOperations {
    create_directory: "create probe output directory",
    create_temp: "create temporary probe output",
    write: "write probe output",
    sync: "sync probe output",
    persist: "write probe output",
};

/// Whether the opt-in real-binary contract probe gate is enabled.
///
/// Only the exact value `"1"` enables the ignored end-to-end test; the
/// default test suite never spawns a real OMP binary.
pub fn opt_in_enabled(value: Option<&str>) -> bool {
    value == Some("1")
}

/// Typed `omp-probe` failure with sanitized `Display`.
#[derive(Debug)]
pub enum OmpProbeError {
    /// Loading the strict pinned manifest failed.
    Manifest(OmpManifestError),
    /// Running the contract probe failed.
    Probe(ContractProbeError),
    /// Probe output serialization or verification failed.
    Output(ContractProbeOutputError),
    /// Recording the measured capability in the pinned manifest failed.
    Record(OmpManifestCheckError),
    /// Verifying the manifest and staged target hashes failed.
    Verify(OmpManifestCheckError),
    /// A filesystem operation failed.
    Io {
        /// Path being read or written.
        path: PathBuf,
        /// Operation that failed.
        operation: &'static str,
        /// Underlying I/O error.
        source: io::Error,
    },
}

impl fmt::Display for OmpProbeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Manifest(error) => write!(formatter, "OMP manifest error: {error}"),
            Self::Probe(error) => write!(formatter, "{error}"),
            Self::Output(error) => write!(formatter, "contract probe output invalid: {error}"),
            Self::Record(error) => {
                write!(formatter, "failed to record OMP probe capability: {error}")
            }
            Self::Verify(error) => write!(formatter, "OMP manifest verification failed: {error}"),
            Self::Io {
                operation, source, ..
            } => write!(formatter, "failed to {operation}: {source}"),
        }
    }
}

impl std::error::Error for OmpProbeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Manifest(error) => Some(error),
            Self::Probe(error) => Some(error),
            Self::Output(error) => Some(error),
            Self::Record(error) => Some(error),
            Self::Verify(error) => Some(error),
            Self::Io { source, .. } => Some(source),
        }
    }
}

/// Inputs for one explicit `omp-probe` run.
#[derive(Debug, Clone)]
pub struct ProbeOptions<'a> {
    /// Repository root containing `resources/omp/manifest.json`.
    pub repo_root: &'a Path,
    /// Explicit binary override (`--binary`); wins over environment and staged
    /// lookup.
    pub binary: Option<&'a Path>,
    /// Record the measured steering capability in the pinned manifest and
    /// verify target hash coverage. Defaults to `true`; set `false` for a dry
    /// run (`--no-record`).
    pub record: bool,
    /// Optional path to write verified probe output atomically.
    pub output: Option<&'a Path>,
    /// Skip cleanly when no binary is configured or present.
    pub skip_when_binary_missing: bool,
    /// Optional `TESSIK_HOME` override for the probe scratch home.
    pub tessik_home: Option<&'a Path>,
    /// Optional Hub executable path for bundled resource resolution.
    pub hub_exe: Option<&'a Path>,
    /// Optional ambient environment snapshot; `None` reads the process env.
    pub ambient: Option<&'a BTreeMap<OsString, OsString>>,
    /// Injectable RPC framing and timeout limits.
    pub limits: RpcLimits,
}

impl<'a> ProbeOptions<'a> {
    /// Construct default options rooted at `repo_root`.
    pub fn new(repo_root: &'a Path) -> Self {
        Self {
            repo_root,
            binary: None,
            record: true,
            output: None,
            skip_when_binary_missing: false,
            tessik_home: None,
            hub_exe: None,
            ambient: None,
            limits: RpcLimits::default(),
        }
    }

    /// Set or clear the explicit binary override.
    pub fn with_binary(mut self, binary: Option<&'a Path>) -> Self {
        self.binary = binary;
        self
    }

    /// Set whether to record the measured capability.
    pub fn with_record(mut self, record: bool) -> Self {
        self.record = record;
        self
    }

    /// Set or clear the output file path.
    pub fn with_output(mut self, output: Option<&'a Path>) -> Self {
        self.output = output;
        self
    }

    /// Set whether a missing binary skips cleanly.
    pub fn with_skip_when_binary_missing(mut self, skip: bool) -> Self {
        self.skip_when_binary_missing = skip;
        self
    }

    /// Set or clear the `TESSIK_HOME` override.
    pub fn with_tessik_home(mut self, tessik_home: Option<&'a Path>) -> Self {
        self.tessik_home = tessik_home;
        self
    }

    /// Set or clear the Hub executable path.
    pub fn with_hub_exe(mut self, hub_exe: Option<&'a Path>) -> Self {
        self.hub_exe = hub_exe;
        self
    }

    /// Set or clear the ambient environment snapshot.
    pub fn with_ambient(mut self, ambient: Option<&'a BTreeMap<OsString, OsString>>) -> Self {
        self.ambient = ambient;
        self
    }

    /// Set the RPC limits.
    pub fn with_limits(mut self, limits: RpcLimits) -> Self {
        self.limits = limits;
        self
    }
}

/// Outcome of one `omp-probe` invocation.
#[derive(Debug, Clone, PartialEq)]
pub enum OmpProbeOutcome {
    /// Probe skipped cleanly with no manifest or output mutation.
    Skipped(ContractProbeSkipReason),
    /// Probe completed with verified output.
    Completed(CompletedProbe),
}

/// Run the opt-in pinned-binary contract probe from `xtask`.
///
/// Loads the strict pinned manifest and enforces manifest integrity plus
/// staged target hash coverage before doing anything else, chooses the binary
/// override (`--binary`, then `TESSIK_OMP_BIN`, then a staged host-target
/// binary), runs the contract probe in an isolated temporary home, enforces
/// strict output verification, optionally writes the verified output
/// atomically, and records the measured steering capability by default before
/// re-verifying the manifest.
pub fn run_probe(options: ProbeOptions<'_>) -> Result<OmpProbeOutcome, OmpProbeError> {
    let manifest_path = options.repo_root.join(OMP_MANIFEST_PATH);
    let loaded = load_manifest_file(&manifest_path).map_err(OmpProbeError::Manifest)?;
    verify_manifest(options.repo_root).map_err(OmpProbeError::Verify)?;

    let override_path = match options.binary {
        Some(path) => Some(path.to_path_buf()),
        None => omp_bin_env_override(options.ambient)
            .or_else(|| staged_binary_override(options.repo_root)),
    };

    let temp_home;
    let tessik_home: &Path = match options.tessik_home {
        Some(path) => path,
        None => {
            temp_home = create_private_temp_home().map_err(|source| OmpProbeError::Io {
                path: std::env::temp_dir(),
                operation: "create temporary TESSIK_HOME",
                source,
            })?;
            temp_home.path()
        }
    };

    let current_exe;
    let hub_exe: &Path = match options.hub_exe {
        Some(path) => path,
        None => {
            current_exe = std::env::current_exe().map_err(|source| OmpProbeError::Io {
                path: PathBuf::new(),
                operation: "resolve current executable",
                source,
            })?;
            &current_exe
        }
    };

    let request = ContractProbeRequest::new(&loaded, tessik_home, hub_exe, options.limits.clone())
        .with_override_path(override_path.as_deref())
        .with_target(current_target())
        .with_ambient(options.ambient)
        .with_enabled(true)
        .with_skip_when_binary_missing(options.skip_when_binary_missing);

    match run_contract_probe(request).map_err(OmpProbeError::Probe)? {
        ContractProbeOutcome::Skipped(reason) => Ok(OmpProbeOutcome::Skipped(reason)),
        ContractProbeOutcome::Completed(report) => Ok(OmpProbeOutcome::Completed(
            complete_probe_after_manifest_verification(
                options.repo_root,
                &report,
                options.record,
                options.output,
                true,
            )?,
        )),
    }
}

#[cfg(unix)]
fn create_private_temp_home() -> io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;

    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
}

#[cfg(not(unix))]
fn create_private_temp_home() -> io::Result<tempfile::TempDir> {
    tempfile::tempdir()
}

fn staged_binary_override(repo_root: &Path) -> Option<PathBuf> {
    let target = current_target()?;
    let resource_dir = Path::new(OMP_MANIFEST_PATH)
        .parent()
        .unwrap_or_else(|| Path::new("resources/omp"));
    let path = repo_root
        .join(resource_dir)
        .join(target)
        .join(staged_binary_name(target));
    path.exists().then_some(path)
}

/// Verified completed probe output and optional manifest recording result.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletedProbe {
    /// Verified contract probe report.
    pub report: ContractProbeReport,
    /// Canonical compact JSON serialization of the verified report.
    pub serialized: String,
    /// Manifest verification report when `record` updated the manifest.
    pub manifest: Option<ManifestReport>,
}

/// Serialize and strictly verify a probe report, enforce manifest integrity
/// and staged target hash coverage, then optionally record its measured
/// steering capability.
pub fn complete_probe(
    repo_root: &Path,
    report: &ContractProbeReport,
    record: bool,
) -> Result<CompletedProbe, OmpProbeError> {
    complete_probe_with_output(repo_root, report, record, None)
}

/// Serialize and strictly verify a probe report, enforce manifest integrity
/// and staged target hash coverage before any write, write optional probe
/// output atomically, then optionally record the measured steering capability
/// and re-verify the manifest.
pub fn complete_probe_with_output(
    repo_root: &Path,
    report: &ContractProbeReport,
    record: bool,
    output: Option<&Path>,
) -> Result<CompletedProbe, OmpProbeError> {
    complete_probe_after_manifest_verification(repo_root, report, record, output, false)
}

fn complete_probe_after_manifest_verification(
    repo_root: &Path,
    report: &ContractProbeReport,
    record: bool,
    output: Option<&Path>,
    manifest_preverified: bool,
) -> Result<CompletedProbe, OmpProbeError> {
    let serialized = serialize_contract_probe_report(report).map_err(OmpProbeError::Output)?;
    let verified = verify_contract_probe_output(&serialized).map_err(OmpProbeError::Output)?;
    if !manifest_preverified {
        verify_manifest(repo_root).map_err(OmpProbeError::Verify)?;
    }
    if let Some(path) = output {
        write_probe_output(path, &serialized)?;
    }
    let manifest = if record {
        record_probed_capability(repo_root, verified.capabilities.native_mid_turn_steering)
            .map_err(OmpProbeError::Record)?;
        Some(verify_manifest(repo_root).map_err(OmpProbeError::Verify)?)
    } else {
        None
    };
    Ok(CompletedProbe {
        report: verified,
        serialized,
        manifest,
    })
}

/// Write serialized probe output atomically through a same-directory temp file.
pub fn write_probe_output(path: &Path, serialized: &str) -> Result<(), OmpProbeError> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    write_atomic_file(
        path,
        parent,
        serialized,
        true,
        PROBE_OUTPUT_WRITE_OPERATIONS,
    )
    .map_err(|error| OmpProbeError::Io {
        path: error.path,
        operation: error.operation,
        source: error.source,
    })
}

/// Read and strictly verify an existing contract probe output file.
///
/// Returns the canonical compact JSON serialization of the verified report.
pub fn verify_output_file(path: &Path) -> Result<String, OmpProbeError> {
    let text = fs::read_to_string(path).map_err(|source| OmpProbeError::Io {
        path: path.to_path_buf(),
        operation: "read probe output",
        source,
    })?;
    let report = verify_contract_probe_output(&text).map_err(OmpProbeError::Output)?;
    serialize_contract_probe_report(&report).map_err(OmpProbeError::Output)
}
