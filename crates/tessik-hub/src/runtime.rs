//! Hub-owned OMP runtime availability state initialized by the cached startup
//! capability probe (ADR 0004, TES-72).
//!
//! Startup runs at most one cached scratch probe per pinned manifest SHA-256.
//! Any failure maps to a typed [`RuntimeState::Unavailable`] with a sanitized
//! reason so the Hub keeps serving and callers can refuse OMP-dependent work
//! with `runtime_unavailable` instead of crashing startup.

use std::fmt;
use std::path::Path;

use tessik_agent::launch::SessionModel;
use tessik_agent::omp::{
    OmpCapabilities, ProbeError, ProbeErrorKind, StartupProbeRequest, load_pinned_manifest,
    run_startup_probe,
};
use tessik_agent::rpc::limits::RpcLimits;
use tessik_contract::{ErrorCode, Provider};

/// Explicit provider used by the credential-free startup probe spawn.
pub const STARTUP_PROBE_PROVIDER: Provider = Provider::Deepseek;
/// Explicit model id used by the startup probe spawn (never prompted).
pub const STARTUP_PROBE_MODEL_ID: &str = "deepseek-v4-flash";
/// Explicit thinking level used by the startup probe spawn.
pub const STARTUP_PROBE_THINKING_LEVEL: &str = "high";

/// Verified runtime facts reported by a successful cached startup probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeInfo {
    /// Raw pinned manifest SHA-256 the probe outcome was verified against.
    pub manifest_sha256: String,
    /// Verified pinned OMP version.
    pub omp_version: String,
    /// Capability flags from the pinned manifest.
    pub capabilities: OmpCapabilities,
    /// Whether the outcome came from the owner-only probe cache.
    pub cached: bool,
}

/// Sanitized, typed reason the OMP runtime is unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeUnavailableReason {
    /// The embedded pinned manifest failed validation.
    ManifestInvalid,
    /// The current platform target is not supported by the pinned manifest.
    UnsupportedTarget,
    /// Binary resolution, ownership, permission, or checksum verification
    /// failed.
    BinaryResolution,
    /// The pinned binary `--version` probe failed or disagreed with the
    /// manifest.
    BinaryVersion,
    /// Probe preparation, environment construction, or spawn failed.
    Launch,
    /// The owner-only probe cache could not be read or written safely.
    Cache,
    /// The temporary probe home could not be created, validated, or cleaned up.
    TempHome,
    /// The `ready` handshake frame was missing or advertised unsupported
    /// protocol versions.
    HandshakeReady,
    /// Protocol v2 negotiation failed.
    HandshakeNegotiate,
    /// The `get_state` handshake step failed.
    HandshakeGetState,
    /// The `set_host_tools` handshake step failed.
    HandshakeSetHostTools,
    /// `set_host_tools` did not acknowledge the exact requested tool names.
    ToolNames,
    /// `dumpTools` did not match the expected built-in or host-tool surface.
    DumpTools,
    /// A reported host-tool canonical schema hash did not match.
    SchemaHash,
    /// The probe handshake or control command timed out.
    Timeout,
    /// Any other RPC framing or transport failure during the probe.
    Rpc,
    /// The Hub could not determine its own executable path for bundled
    /// resource resolution.
    HubExecutableUnavailable,
}

impl RuntimeUnavailableReason {
    /// Stable snake_case reason string for logs and typed surfaces.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ManifestInvalid => "manifest_invalid",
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
            Self::HubExecutableUnavailable => "hub_executable_unavailable",
        }
    }
}

impl From<ProbeErrorKind> for RuntimeUnavailableReason {
    fn from(kind: ProbeErrorKind) -> Self {
        match kind {
            ProbeErrorKind::UnsupportedTarget => Self::UnsupportedTarget,
            ProbeErrorKind::BinaryResolution => Self::BinaryResolution,
            ProbeErrorKind::BinaryVersion => Self::BinaryVersion,
            ProbeErrorKind::Launch => Self::Launch,
            ProbeErrorKind::Cache => Self::Cache,
            ProbeErrorKind::TempHome => Self::TempHome,
            ProbeErrorKind::HandshakeReady => Self::HandshakeReady,
            ProbeErrorKind::HandshakeNegotiate => Self::HandshakeNegotiate,
            ProbeErrorKind::HandshakeGetState => Self::HandshakeGetState,
            ProbeErrorKind::HandshakeSetHostTools => Self::HandshakeSetHostTools,
            ProbeErrorKind::ToolNames => Self::ToolNames,
            ProbeErrorKind::DumpTools => Self::DumpTools,
            ProbeErrorKind::SchemaHash => Self::SchemaHash,
            ProbeErrorKind::Timeout => Self::Timeout,
            ProbeErrorKind::Rpc => Self::Rpc,
        }
    }
}

impl fmt::Display for RuntimeUnavailableReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Typed OMP runtime-unavailable state with sanitized `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeUnavailable {
    /// Typed reason the runtime cannot serve OMP Sessions.
    pub reason: RuntimeUnavailableReason,
}

impl RuntimeUnavailable {
    /// Build the sanitized state for a confirmed probe failure.
    pub fn from_probe_error(error: &ProbeError) -> Self {
        Self {
            reason: RuntimeUnavailableReason::from(error.kind()),
        }
    }

    /// Stable snake_case reason string for logs and typed surfaces.
    pub const fn as_str(&self) -> &'static str {
        self.reason.as_str()
    }

    /// Contract error code callers return when OMP-dependent work is refused.
    pub const fn code(&self) -> ErrorCode {
        ErrorCode::RuntimeUnavailable
    }
}

impl fmt::Display for RuntimeUnavailable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "OMP runtime unavailable: {}",
            self.reason.as_str()
        )
    }
}

impl std::error::Error for RuntimeUnavailable {}

/// Hub-owned OMP runtime availability, initialized once at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeState {
    /// The cached startup probe succeeded and OMP Sessions may use the runtime.
    Available(RuntimeInfo),
    /// The probe failed; the Hub keeps serving and OMP-dependent work refuses
    /// with the typed reason.
    Unavailable(RuntimeUnavailable),
}

impl RuntimeState {
    /// Borrow the runtime facts or the typed unavailable reason.
    pub fn availability(&self) -> Result<&RuntimeInfo, &RuntimeUnavailable> {
        match self {
            Self::Available(info) => Ok(info),
            Self::Unavailable(unavailable) => Err(unavailable),
        }
    }
}

fn startup_probe_model() -> SessionModel {
    SessionModel {
        provider: STARTUP_PROBE_PROVIDER,
        model_id: STARTUP_PROBE_MODEL_ID.to_string(),
        thinking_level: STARTUP_PROBE_THINKING_LEVEL.to_string(),
    }
}

/// Run the cached startup probe from an explicit agent request and map every
/// outcome to a typed [`RuntimeState`]. Never panics or returns an error.
pub fn initialize_runtime_from_request(request: StartupProbeRequest<'_>) -> RuntimeState {
    match run_startup_probe(request) {
        Ok(report) => RuntimeState::Available(RuntimeInfo {
            manifest_sha256: report.manifest_sha256,
            omp_version: report.omp_version,
            capabilities: report.capabilities,
            cached: report.cached,
        }),
        Err(error) => RuntimeState::Unavailable(RuntimeUnavailable::from_probe_error(&error)),
    }
}

/// Load the embedded pinned manifest and run the cached startup probe for the
/// current Hub home and executable. Any failure becomes a typed
/// [`RuntimeState::Unavailable`] so Hub startup continues.
pub fn initialize_runtime(home: &Path, hub_exe: &Path) -> RuntimeState {
    let loaded = match load_pinned_manifest() {
        Ok(loaded) => loaded,
        Err(_) => {
            return RuntimeState::Unavailable(RuntimeUnavailable {
                reason: RuntimeUnavailableReason::ManifestInvalid,
            });
        }
    };
    let request = StartupProbeRequest::new(
        &loaded,
        home,
        hub_exe,
        startup_probe_model(),
        RpcLimits::default(),
    );
    initialize_runtime_from_request(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_probe_kind_maps_to_a_distinct_sanitized_reason() {
        let cases = [
            (ProbeErrorKind::UnsupportedTarget, "unsupported_target"),
            (ProbeErrorKind::BinaryResolution, "binary_resolution"),
            (ProbeErrorKind::BinaryVersion, "binary_version"),
            (ProbeErrorKind::Launch, "launch"),
            (ProbeErrorKind::Cache, "cache"),
            (ProbeErrorKind::TempHome, "temp_home"),
            (ProbeErrorKind::HandshakeReady, "handshake_ready"),
            (ProbeErrorKind::HandshakeNegotiate, "handshake_negotiate"),
            (ProbeErrorKind::HandshakeGetState, "handshake_get_state"),
            (
                ProbeErrorKind::HandshakeSetHostTools,
                "handshake_set_host_tools",
            ),
            (ProbeErrorKind::ToolNames, "tool_names"),
            (ProbeErrorKind::DumpTools, "dump_tools"),
            (ProbeErrorKind::SchemaHash, "schema_hash"),
            (ProbeErrorKind::Timeout, "timeout"),
            (ProbeErrorKind::Rpc, "rpc"),
        ];
        for (kind, expected) in cases {
            let reason = RuntimeUnavailableReason::from(kind);
            assert_eq!(reason.as_str(), expected);
            assert_eq!(reason.to_string(), expected);
            let unavailable = RuntimeUnavailable { reason };
            assert_eq!(unavailable.code(), ErrorCode::RuntimeUnavailable);
            assert_eq!(
                unavailable.to_string(),
                format!("OMP runtime unavailable: {expected}")
            );
        }
        assert_eq!(
            RuntimeUnavailableReason::ManifestInvalid.as_str(),
            "manifest_invalid"
        );
        assert_eq!(
            RuntimeUnavailableReason::HubExecutableUnavailable.as_str(),
            "hub_executable_unavailable"
        );
    }

    #[test]
    fn availability_returns_the_matching_side() {
        let info = RuntimeInfo {
            manifest_sha256: "a".repeat(64),
            omp_version: "18.12.6".to_string(),
            capabilities: OmpCapabilities {
                native_mid_turn_steering: false,
            },
            cached: true,
        };
        let available = RuntimeState::Available(info.clone());
        assert_eq!(available.availability(), Ok(&info));
        let unavailable = RuntimeState::Unavailable(RuntimeUnavailable {
            reason: RuntimeUnavailableReason::ManifestInvalid,
        });
        let error = unavailable
            .availability()
            .expect_err("unavailable state must return Err");
        assert_eq!(error.reason, RuntimeUnavailableReason::ManifestInvalid);
    }
}
