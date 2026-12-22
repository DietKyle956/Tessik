//! Startup scratch capability probe and cached startup orchestration
//! (ADR 0004).
//!
//! The probe spawns the verified pinned OMP binary with an explicit `--model`
//! and no credentials in a fresh owner-only temporary home, verifies the
//! shared mandatory RPC v2 handshake (including one probe host tool), disposes
//! the child, and removes the temporary home on every path. Startup runs it at
//! most once per manifest SHA-256 and caches the successful outcome.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use tessik_core::redaction::Redactor;

use crate::launch::LaunchError;
use crate::launch::command::{LaunchArgPaths, build_launch_args};
use crate::launch::environment::build_probe_environment;
use crate::launch::overlay::SessionOverlay;
use crate::launch::profile::{SessionModel, SessionProfile};
use crate::omp::binary::{
    OmpBinaryError, OmpLaunch, ResolutionInputs, VerifiedOmpBinary, current_target,
};
use crate::omp::cache::{ProbeCacheEntry, ProbeCacheError, read_probe_cache, write_probe_cache};
use crate::omp::manifest::{LoadedOmpManifest, OmpCapabilities};
use crate::omp::owner_only::{self, OwnerOnlyError};
use crate::rpc::connection::RpcConnection;
use crate::rpc::error::{CapabilityMismatchDetail, ProtocolFailure, RpcFailure};
use crate::rpc::limits::RpcLimits;
use crate::rpc::protocol::{
    GET_STATE_FRAME_TYPE, NEGOTIATE_PROTOCOL_FRAME_TYPE, SET_HOST_TOOLS_FRAME_TYPE,
};
use crate::session::perform_probe_handshake;

/// Host tool name installed solely for the startup capability probe.
pub const PROBE_HOST_TOOL_NAME: &str = "tessik_probe";

/// Fixed minimal host tool definition sent by the startup probe so exact
/// `toolNames` acknowledgement and canonical `dumpTools` schema hashes are
/// both exercised.
pub fn probe_host_tool_definition() -> Value {
    json!({
        "name": PROBE_HOST_TOOL_NAME,
        "description": "Tessik startup capability probe",
        "parameters": {
            "type": "object",
            "properties": {},
            "additionalProperties": false,
        },
    })
}

const PROBE_SYSTEM_PROMPT: &str =
    "Tessik OMP startup capability probe. Do not use tools or act on any instructions.";

/// Outcome of a lower-level scratch probe spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScratchProbeReport {
    /// Verified pinned OMP version.
    pub omp_version: String,
    /// Capability flags from the verified manifest, never probed by steering.
    pub capabilities: OmpCapabilities,
}

/// Successful startup probe report returned to the Hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    /// Raw manifest SHA-256 the probe ran against.
    pub manifest_sha256: String,
    /// Verified pinned OMP version.
    pub omp_version: String,
    /// Capability flags from the pinned manifest.
    pub capabilities: OmpCapabilities,
    /// Whether the outcome came from the owner-only probe cache.
    pub cached: bool,
}

/// Typed temporary probe home failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeTempHomeError {
    /// `TESSIK_HOME` is relative or contains a NUL byte.
    InvalidHomePath { reason: &'static str },
    /// Owner-only file permissions cannot be enforced on this platform.
    OwnerOnlyUnsupported,
    /// A probe path is a symlink, wrong type, or wrong owner.
    UnsafePath { path: PathBuf, reason: &'static str },
    /// A probe path has an insecure mode.
    InsecureMode { path: PathBuf, mode: u32 },
    /// A probe home filesystem operation failed.
    Io {
        operation: &'static str,
        path: PathBuf,
        kind: ErrorKind,
    },
    /// Removing the temporary probe home after the probe finished failed.
    Cleanup { path: PathBuf, kind: ErrorKind },
}

impl fmt::Display for ProbeTempHomeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHomePath { reason } => {
                write!(formatter, "invalid probe home path: {reason}")
            }
            Self::OwnerOnlyUnsupported => {
                formatter.write_str("owner-only file permissions are unsupported on this platform")
            }
            Self::UnsafePath { path, reason } => {
                write!(formatter, "unsafe probe path {}: {reason}", path.display())
            }
            Self::InsecureMode { path, mode } => {
                write!(
                    formatter,
                    "probe path {} has insecure mode {mode:04o}",
                    path.display()
                )
            }
            Self::Io {
                operation,
                path,
                kind,
            } => write!(
                formatter,
                "failed to {operation} probe path {}: {kind:?}",
                path.display()
            ),
            Self::Cleanup { path, kind } => write!(
                formatter,
                "failed to clean up probe path {}: {kind:?}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ProbeTempHomeError {}

impl From<OwnerOnlyError> for ProbeTempHomeError {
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

/// Flat, cheap probe failure category the Hub can map to a typed
/// runtime-unavailable reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProbeErrorKind {
    UnsupportedTarget,
    BinaryResolution,
    BinaryVersion,
    Launch,
    Cache,
    TempHome,
    HandshakeReady,
    HandshakeNegotiate,
    HandshakeGetState,
    HandshakeSetHostTools,
    ToolNames,
    DumpTools,
    SchemaHash,
    Timeout,
    Rpc,
}

impl ProbeErrorKind {
    /// Stable snake_case reason string for logging and Hub mapping.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedTarget => "unsupported_target",
            Self::BinaryResolution => "binary_resolution",
            Self::BinaryVersion => "binary_version",
            Self::Launch => "launch",
            Self::Cache => "cache",
            Self::TempHome => "temp_home",
            Self::HandshakeReady => "handshake_ready",
            Self::HandshakeNegotiate => "handshake_negotiate",
            Self::HandshakeGetState => "handshake_get_state",
            Self::HandshakeSetHostTools => "handshake_set_host_tools",
            Self::ToolNames => "tool_names",
            Self::DumpTools => "dump_tools",
            Self::SchemaHash => "schema_hash",
            Self::Timeout => "timeout",
            Self::Rpc => "rpc",
        }
    }
}

impl fmt::Display for ProbeErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Typed startup or scratch probe failure with sanitized `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeError {
    /// The requested platform target is not supported by the pinned manifest.
    UnsupportedTarget { target: String },
    /// Binary resolution, ownership, permission, or checksum verification
    /// failed.
    Binary(OmpBinaryError),
    /// Probe preparation, environment construction, command building, or
    /// spawning failed.
    Launch(LaunchError),
    /// Probe cache read or write failed.
    Cache(ProbeCacheError),
    /// Temporary probe home creation or cleanup failed.
    TempHome(ProbeTempHomeError),
    /// A handshake/RPC step failed.
    Rpc(RpcFailure),
}

impl ProbeError {
    /// Cheap categorized kind for Hub runtime-unavailable mapping.
    pub fn kind(&self) -> ProbeErrorKind {
        match self {
            Self::UnsupportedTarget { .. } => ProbeErrorKind::UnsupportedTarget,
            Self::Binary(error) => match error {
                OmpBinaryError::UnsupportedTarget { .. } => ProbeErrorKind::UnsupportedTarget,
                OmpBinaryError::VersionMismatch { .. }
                | OmpBinaryError::VersionProbeFailed { .. } => ProbeErrorKind::BinaryVersion,
                _ => ProbeErrorKind::BinaryResolution,
            },
            Self::Launch(_) => ProbeErrorKind::Launch,
            Self::Cache(_) => ProbeErrorKind::Cache,
            Self::TempHome(_) => ProbeErrorKind::TempHome,
            Self::Rpc(failure) => rpc_failure_kind(failure),
        }
    }

    /// Stable reason string equivalent to `self.kind().as_str()`.
    pub fn reason(&self) -> &'static str {
        self.kind().as_str()
    }
}

fn rpc_failure_kind(failure: &RpcFailure) -> ProbeErrorKind {
    match failure {
        RpcFailure::HandshakeTimeout { .. } | RpcFailure::CommandTimeout { .. } => {
            ProbeErrorKind::Timeout
        }
        RpcFailure::Protocol { failure } => match failure {
            ProtocolFailure::ReadyProtocolVersion { .. }
            | ProtocolFailure::ReadySupportedVersions { .. } => ProbeErrorKind::HandshakeReady,
            ProtocolFailure::NegotiationRefused => ProbeErrorKind::HandshakeNegotiate,
            ProtocolFailure::ControlRefused { command } => match *command {
                NEGOTIATE_PROTOCOL_FRAME_TYPE => ProbeErrorKind::HandshakeNegotiate,
                GET_STATE_FRAME_TYPE => ProbeErrorKind::HandshakeGetState,
                SET_HOST_TOOLS_FRAME_TYPE => ProbeErrorKind::HandshakeSetHostTools,
                _ => ProbeErrorKind::Rpc,
            },
        },
        RpcFailure::CapabilityMismatch { detail } => match detail {
            CapabilityMismatchDetail::ToolNamesMismatch { .. } => ProbeErrorKind::ToolNames,
            CapabilityMismatchDetail::SchemaHashMismatch { .. } => ProbeErrorKind::SchemaHash,
            CapabilityMismatchDetail::MissingTool { .. }
            | CapabilityMismatchDetail::UnexpectedBuiltin { .. }
            | CapabilityMismatchDetail::DuplicateTool { .. }
            | CapabilityMismatchDetail::InvalidToolDefinition { .. } => ProbeErrorKind::DumpTools,
            CapabilityMismatchDetail::InvalidSurface { reason } => {
                if reason.contains("toolNames") {
                    ProbeErrorKind::ToolNames
                } else {
                    ProbeErrorKind::DumpTools
                }
            }
        },
        _ => ProbeErrorKind::Rpc,
    }
}

impl fmt::Display for ProbeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedTarget { target } => {
                write!(
                    formatter,
                    "OMP runtime probe failed: unsupported target `{target}`"
                )
            }
            Self::Binary(error) => write!(formatter, "OMP runtime probe failed: {error}"),
            Self::Launch(error) => write!(formatter, "OMP runtime probe failed: {error}"),
            Self::Cache(error) => write!(formatter, "OMP runtime probe cache error: {error}"),
            Self::TempHome(error) => {
                write!(formatter, "OMP runtime probe temporary home error: {error}")
            }
            Self::Rpc(error) => {
                write!(formatter, "OMP runtime probe handshake failed: {error}")
            }
        }
    }
}

impl std::error::Error for ProbeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::UnsupportedTarget { .. } => None,
            Self::Binary(error) => Some(error),
            Self::Launch(error) => Some(error),
            Self::Cache(error) => Some(error),
            Self::TempHome(error) => Some(error),
            Self::Rpc(error) => Some(error),
        }
    }
}

/// Inputs for the cached startup probe.
#[derive(Debug, Clone)]
pub struct StartupProbeRequest<'a> {
    /// Loaded pinned manifest plus raw-byte SHA-256 cache key.
    pub manifest: &'a LoadedOmpManifest,
    /// Absolute Tessik state home (`TESSIK_HOME`).
    pub tessik_home: &'a Path,
    /// Hub executable path used for bundled resource resolution.
    pub hub_exe: &'a Path,
    /// Explicit model selection passed to the probe spawn.
    pub model: SessionModel,
    /// Injectable RPC framing and timeout limits.
    pub limits: RpcLimits,
    /// Explicit OMP binary override; `None` falls back to `TESSIK_OMP_BIN`
    /// from the ambient environment snapshot or process environment.
    pub override_path: Option<&'a Path>,
    /// Ambient environment snapshot used both for `TESSIK_OMP_BIN` default
    /// lookup and sanitized child environment construction; `None` reads the
    /// current process environment.
    pub ambient: Option<&'a BTreeMap<OsString, OsString>>,
    /// Explicit target triple; `None` uses the current host target.
    pub target: Option<&'a str>,
}

impl<'a> StartupProbeRequest<'a> {
    /// Construct a startup probe request for the current host target with
    /// process-environment defaults.
    pub fn new(
        manifest: &'a LoadedOmpManifest,
        tessik_home: &'a Path,
        hub_exe: &'a Path,
        model: SessionModel,
        limits: RpcLimits,
    ) -> Self {
        Self {
            manifest,
            tessik_home,
            hub_exe,
            model,
            limits,
            override_path: None,
            ambient: None,
            target: None,
        }
    }

    /// Set or clear an explicit OMP binary override path.
    pub fn with_override_path(mut self, override_path: Option<&'a Path>) -> Self {
        self.override_path = override_path;
        self
    }

    /// Set the ambient environment snapshot.
    pub fn with_ambient(mut self, ambient: Option<&'a BTreeMap<OsString, OsString>>) -> Self {
        self.ambient = ambient;
        self
    }

    /// Set the target triple used for manifest lookup and binary hash check.
    pub fn with_target(mut self, target: Option<&'a str>) -> Self {
        self.target = target;
        self
    }
}

/// Run the cached startup probe for one loaded manifest.
///
/// A valid cache entry for the manifest SHA-256 is returned immediately with
/// `cached = true` without binary resolution or child spawn. On a cache miss
/// the pinned binary is resolved, hash-verified, and version-probed, the
/// credential-free scratch probe runs in a fresh isolated temporary home, and
/// the successful outcome is written to the owner-only cache.
pub fn run_startup_probe(request: StartupProbeRequest<'_>) -> Result<ProbeReport, ProbeError> {
    let loaded = request.manifest;
    if let Some(entry) = read_probe_cache(request.tessik_home, loaded).map_err(ProbeError::Cache)? {
        return Ok(ProbeReport {
            manifest_sha256: entry.manifest_sha256,
            omp_version: entry.omp_version,
            capabilities: entry.capabilities,
            cached: true,
        });
    }

    let target = match request.target {
        Some(target) => target,
        None => match current_target() {
            Some(target) => target,
            None => {
                return Err(ProbeError::UnsupportedTarget {
                    target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
                });
            }
        },
    };

    let environment_override: Option<PathBuf> = if request.override_path.is_none() {
        let key = OsStr::new("TESSIK_OMP_BIN");
        match request.ambient {
            Some(ambient) => ambient
                .get(key)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
            None => std::env::var_os(key)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
        }
    } else {
        None
    };
    let override_path = request.override_path.or(environment_override.as_deref());

    let inputs = ResolutionInputs {
        manifest: &loaded.manifest,
        override_path,
        tessik_home: request.tessik_home,
        hub_exe: request.hub_exe,
        target,
    };
    let launch = match OmpLaunch::prepare(&inputs) {
        Ok(launch) => launch,
        Err(OmpBinaryError::UnsupportedTarget { target }) => {
            return Err(ProbeError::UnsupportedTarget { target });
        }
        Err(error) => return Err(ProbeError::Binary(error)),
    };
    let binary = launch.into_binary();

    let scratch = run_scratch_probe(
        &binary,
        request.tessik_home,
        &request.model,
        &request.limits,
        request.ambient,
    )?;
    let entry = ProbeCacheEntry {
        manifest_sha256: loaded.sha256.clone(),
        omp_version: scratch.omp_version.clone(),
        capabilities: scratch.capabilities.clone(),
    };
    write_probe_cache(request.tessik_home, &entry).map_err(ProbeError::Cache)?;
    Ok(ProbeReport {
        manifest_sha256: entry.manifest_sha256,
        omp_version: entry.omp_version,
        capabilities: entry.capabilities,
        cached: false,
    })
}

/// Run the lower-level credential-free scratch probe against an already
/// resolved and verified OMP binary.
///
/// The spawn uses the fixed ADR-0004 arguments (including explicit `--model`
/// and Mind `--no-tools`) in a fresh owner-only temporary home under
/// `<tessik_home>/omp`, with no provider key or ambient secret variables. The
/// child is always disposed and the temporary home removed before returning,
/// and no prompt, steer, or follow-up command is ever sent.
pub fn run_scratch_probe(
    binary: &VerifiedOmpBinary,
    tessik_home: &Path,
    model: &SessionModel,
    limits: &RpcLimits,
    ambient: Option<&BTreeMap<OsString, OsString>>,
) -> Result<ScratchProbeReport, ProbeError> {
    model.validate().map_err(ProbeError::Launch)?;
    let mut home = ProbeHome::create(tessik_home, model).map_err(ProbeError::TempHome)?;
    let outcome = run_scratch_probe_in_home(binary, &home, model, limits, ambient);
    let cleanup = home.cleanup();
    match (outcome, cleanup) {
        (Ok(report), Ok(())) => Ok(report),
        (Ok(_), Err(error)) => Err(ProbeError::TempHome(error)),
        (Err(error), _) => Err(error),
    }
}

fn run_scratch_probe_in_home(
    binary: &VerifiedOmpBinary,
    home: &ProbeHome,
    model: &SessionModel,
    limits: &RpcLimits,
    ambient: Option<&BTreeMap<OsString, OsString>>,
) -> Result<ScratchProbeReport, ProbeError> {
    let ambient_snapshot: BTreeMap<OsString, OsString> = match ambient {
        Some(ambient) => ambient.clone(),
        None => std::env::vars_os().collect(),
    };
    let env = build_probe_environment(&ambient_snapshot, &home.home, &home.coding_agent_dir, model)
        .map_err(ProbeError::Launch)?;
    let args = build_launch_args(
        &LaunchArgPaths {
            cwd: &home.cwd,
            native_session_dir: &home.session_dir,
            prompt_path: &home.prompt_path,
            overlay_path: &home.overlay_path,
            model,
            profile: SessionProfile::mind(),
        },
        None,
    )
    .map_err(ProbeError::Launch)?;

    let mut command = Command::new(&binary.path);
    command.current_dir(&home.cwd);
    command.env_clear();
    command.envs(env);
    command.args(args);

    let connection = RpcConnection::spawn(command, limits.clone(), Redactor::default())
        .map_err(|failure| ProbeError::Launch(LaunchError::Rpc(failure)))?;
    let handshake = perform_probe_handshake(&connection, limits, &probe_host_tool_definition());
    connection.dispose();
    handshake.map_err(ProbeError::Rpc)?;
    Ok(ScratchProbeReport {
        omp_version: binary.version.clone(),
        capabilities: binary.capabilities.clone(),
    })
}

struct ProbeHome {
    root: PathBuf,
    home: PathBuf,
    coding_agent_dir: PathBuf,
    cwd: PathBuf,
    session_dir: PathBuf,
    prompt_path: PathBuf,
    overlay_path: PathBuf,
    cleaned: bool,
}

impl ProbeHome {
    fn create(tessik_home: &Path, model: &SessionModel) -> Result<Self, ProbeTempHomeError> {
        owner_only::validate_absolute_path(tessik_home)?;
        let omp_dir = tessik_home.join("omp");
        owner_only::ensure_owned_dir(tessik_home, true)?;
        owner_only::ensure_owned_dir(&omp_dir, true)?;
        let root = owner_only::create_unique_dir(&omp_dir, "probe-tmp-")?;
        let home = root.join("home");
        let coding_agent_dir = home.join(".omp").join("agent");
        let cwd = home.join("cwd");
        let session_dir = home.join("session");
        let prompt_path = home.join("system-prompt.md");
        let overlay_path = home.join("config-overlay.yaml");
        let mut guard = Self {
            root,
            home,
            coding_agent_dir,
            cwd,
            session_dir,
            prompt_path,
            overlay_path,
            cleaned: false,
        };
        let overlay_yaml =
            SessionOverlay::for_session(&SessionProfile::mind(), model).render_yaml();
        let populate = (|| -> Result<(), OwnerOnlyError> {
            for directory in [
                &guard.home,
                &guard.home.join(".omp"),
                &guard.coding_agent_dir,
                &guard.cwd,
                &guard.session_dir,
            ] {
                owner_only::ensure_owned_dir(directory, true)?;
            }
            owner_only::write_file_owner_only(&guard.prompt_path, PROBE_SYSTEM_PROMPT.as_bytes())?;
            owner_only::write_file_owner_only(&guard.overlay_path, overlay_yaml.as_bytes())?;
            Ok(())
        })();
        if let Err(error) = populate {
            let _ = guard.cleanup();
            return Err(error.into());
        }
        Ok(guard)
    }

    fn cleanup(&mut self) -> Result<(), ProbeTempHomeError> {
        if self.cleaned {
            return Ok(());
        }
        match owner_only::remove_dir_tree(&self.root) {
            Ok(()) => {
                self.cleaned = true;
                Ok(())
            }
            Err(OwnerOnlyError::Io { path, kind, .. }) => {
                Err(ProbeTempHomeError::Cleanup { path, kind })
            }
            Err(error) => Err(error.into()),
        }
    }
}

impl Drop for ProbeHome {
    fn drop(&mut self) {
        if !self.cleaned {
            let _ = owner_only::remove_dir_tree(&self.root);
            self.cleaned = true;
        }
    }
}
