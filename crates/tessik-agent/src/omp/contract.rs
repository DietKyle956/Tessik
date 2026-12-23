//! Opt-in pinned-binary OMP contract probe (ADR 0004, 0005).
//!
//! The probe verifies the pinned binary's startup handshake, resolves the
//! built-in default model IDs without network access, measures native mid-turn
//! steering against a loopback `auth: none` OpenAI-compatible stub provider,
//! and normalizes the turn frames into `tessik-contract` `SessionEvent`s.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tessik_contract::{Provider, SessionEvent, ThinkingLevel};
use tessik_core::redaction::Redactor;

use crate::launch::LaunchError;
use crate::launch::command::{LaunchArgPaths, build_launch_args};
use crate::launch::environment::build_probe_environment;
use crate::launch::profile::{SessionModel, SessionProfile};
use crate::normalize::SessionNormalizer;
use crate::omp::binary::{OmpBinaryError, OmpLaunch, ResolutionInputs, current_target};
use crate::omp::manifest::LoadedOmpManifest;
use crate::omp::probe::{
    ProbeError, ProbeHome, ProbeTempHomeError, probe_host_tool_definition, run_scratch_probe,
};
use crate::rpc::connection::RpcConnection;
use crate::rpc::error::{ProtocolFailure, RpcFailure};
use crate::rpc::limits::RpcLimits;
use crate::rpc::protocol::{
    AGENT_END_FRAME_TYPE, GET_STATE_FRAME_TYPE, NEGOTIATED_PROTOCOL_VERSION,
    PROMPT_RESULT_FRAME_TYPE, SESSION_SETTLED_FIELD, SESSION_SETTLED_FRAME_TYPE,
};
use crate::session::{perform_probe_handshake, response_payload};

pub mod stub;

pub use stub::{LoopbackStubProvider, StubProviderError, StubRequest};

/// Resolve the `TESSIK_OMP_BIN` override from an ambient environment snapshot
/// or, when `ambient` is `None`, from the current process environment.
///
/// Empty values are treated as unset. Explicit overrides take precedence at
/// call sites before this environment fallback is consulted.
pub fn omp_bin_env_override(ambient: Option<&BTreeMap<OsString, OsString>>) -> Option<PathBuf> {
    let key = OsStr::new("TESSIK_OMP_BIN");
    let value = match ambient {
        Some(ambient) => ambient.get(key).cloned(),
        None => std::env::var_os(key),
    };
    value.filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// Static prompt used for the contract probe's single scripted turn.
pub const CONTRACT_PROBE_PROMPT: &str = "Tessik OMP contract probe. Reply with ok.";

/// Static mid-turn steer message used to measure native steering.
pub const CONTRACT_PROBE_STEER_MESSAGE: &str = "Tessik OMP contract probe steer. Continue with ok.";

/// Built-in default model IDs verified by the contract probe (ADR 0005).
pub const CONTRACT_PROBE_DEFAULT_MODEL_IDS: [&str; 2] =
    ["deepseek/deepseek-v4-flash", "zai/glm-5.3-flashx"];

/// Negotiated RPC protocol version recorded in every contract probe report.
pub const CONTRACT_PROBE_PROTOCOL: u32 = NEGOTIATED_PROTOCOL_VERSION;

/// Measured capability flags (never copied from the manifest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MeasuredCapabilities {
    /// Whether mid-turn steering injection was observed: a positive steering
    /// update, a steering user message after the prompt, and a following
    /// assistant message within the same turn.
    pub native_mid_turn_steering: bool,
}

/// Deterministic successful contract probe report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContractProbeReport {
    /// Lowercase hex SHA-256 of the exact manifest bytes used for verification.
    pub manifest_sha256: String,
    /// Pinned OMP version verified by `--version`.
    pub omp_version: String,
    /// Negotiated RPC protocol version (2).
    pub protocol: u32,
    /// Capabilities measured by the probe.
    pub capabilities: MeasuredCapabilities,
    /// Built-in default model IDs resolved by the pinned binary.
    pub verified_default_models: Vec<String>,
    /// Normalized turn events produced through `SessionNormalizer`.
    pub events: Vec<SessionEvent>,
}

/// Typed output serialization or verification failure with sanitized `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractProbeOutputError {
    /// Input is not syntactically valid JSON.
    MalformedJson { line: usize, column: usize },
    /// Input is valid JSON but does not match the strict report schema.
    InvalidReport,
    /// `manifestSha256` is not 64 lowercase hexadecimal characters.
    InvalidManifestSha256,
    /// `ompVersion` is empty or whitespace-only.
    EmptyOmpVersion,
    /// Report protocol is not the negotiated mandatory RPC v2.
    UnsupportedProtocol { expected: u32, actual: u32 },
    /// `verifiedDefaultModels` does not exactly match the ADR 0005 defaults.
    InvalidDefaultModels,
    /// A required normalized event type is missing.
    MissingRequiredEvent(&'static str),
    /// Capability flag and steering evidence contradict each other.
    InconsistentSteeringEvidence,
    /// Report serialization failed.
    Serialization,
}

impl fmt::Display for ContractProbeOutputError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedJson { line, column } => {
                write!(
                    formatter,
                    "malformed contract probe JSON at {line}:{column}"
                )
            }
            Self::InvalidReport => {
                formatter.write_str("contract probe report does not match the strict schema")
            }
            Self::InvalidManifestSha256 => {
                formatter.write_str("contract probe manifestSha256 is invalid")
            }
            Self::EmptyOmpVersion => formatter.write_str("contract probe ompVersion is empty"),
            Self::UnsupportedProtocol { expected, actual } => write!(
                formatter,
                "contract probe protocol {actual} is not the required protocol {expected}"
            ),
            Self::InvalidDefaultModels => {
                formatter.write_str("contract probe verified default model IDs are invalid")
            }
            Self::MissingRequiredEvent(event) => {
                write!(
                    formatter,
                    "contract probe report is missing event `{event}`"
                )
            }
            Self::InconsistentSteeringEvidence => {
                formatter.write_str("contract probe steering evidence contradicts capabilities")
            }
            Self::Serialization => {
                formatter.write_str("contract probe report serialization failed")
            }
        }
    }
}

impl std::error::Error for ContractProbeOutputError {}

/// Serialize a report deterministically as compact JSON.
pub fn serialize_contract_probe_report(
    report: &ContractProbeReport,
) -> Result<String, ContractProbeOutputError> {
    serde_json::to_string(report).map_err(|_| ContractProbeOutputError::Serialization)
}

/// Strictly parse and verify a serialized contract probe report.
///
/// Rejects malformed JSON, unknown fields or event variants, missing fields,
/// non-empty version violations, protocol mismatch, unverified default model
/// IDs, missing required normalized events, and steering evidence that
/// contradicts the measured capability flag.
pub fn verify_contract_probe_output(
    input: &str,
) -> Result<ContractProbeReport, ContractProbeOutputError> {
    let report: ContractProbeReport = match serde_json::from_str(input) {
        Ok(report) => report,
        Err(error) => {
            if error.is_syntax() || error.is_eof() {
                return Err(ContractProbeOutputError::MalformedJson {
                    line: error.line(),
                    column: error.column(),
                });
            }
            return Err(ContractProbeOutputError::InvalidReport);
        }
    };
    verify_report(&report)?;
    Ok(report)
}

fn verify_report(report: &ContractProbeReport) -> Result<(), ContractProbeOutputError> {
    if !is_lowercase_sha256(&report.manifest_sha256) {
        return Err(ContractProbeOutputError::InvalidManifestSha256);
    }
    if report.omp_version.trim().is_empty() {
        return Err(ContractProbeOutputError::EmptyOmpVersion);
    }
    if report.protocol != CONTRACT_PROBE_PROTOCOL {
        return Err(ContractProbeOutputError::UnsupportedProtocol {
            expected: CONTRACT_PROBE_PROTOCOL,
            actual: report.protocol,
        });
    }
    let expected_models: Vec<&str> = CONTRACT_PROBE_DEFAULT_MODEL_IDS.to_vec();
    let actual_models: Vec<&str> = report
        .verified_default_models
        .iter()
        .map(String::as_str)
        .collect();
    if actual_models != expected_models {
        return Err(ContractProbeOutputError::InvalidDefaultModels);
    }

    let prompt_index = prompt_event_index(&report.events)
        .ok_or({ ContractProbeOutputError::MissingRequiredEvent("user_message") })?;
    let assistant_indices = assistant_event_indices(&report.events);
    if assistant_indices.is_empty() {
        return Err(ContractProbeOutputError::MissingRequiredEvent(
            "assistant_message",
        ));
    }
    let steered_index = steered_event_index(&report.events);
    if report.capabilities.native_mid_turn_steering {
        if !has_positive_steering_update(&report.events) {
            return Err(ContractProbeOutputError::MissingRequiredEvent(
                "steering_updated",
            ));
        }
        let Some(steered_index) = steered_index else {
            return Err(ContractProbeOutputError::MissingRequiredEvent(
                "steering_user_message",
            ));
        };
        if steered_index <= prompt_index
            || !assistant_indices.iter().any(|index| *index > steered_index)
        {
            return Err(ContractProbeOutputError::InconsistentSteeringEvidence);
        }
    } else if steered_index.is_some() {
        return Err(ContractProbeOutputError::InconsistentSteeringEvidence);
    }
    Ok(())
}

fn prompt_event_index(events: &[SessionEvent]) -> Option<usize> {
    events.iter().position(|event| {
        matches!(
            event,
            SessionEvent::UserMessage(message)
                if !message.steering && message.text == CONTRACT_PROBE_PROMPT
        )
    })
}

fn steered_event_index(events: &[SessionEvent]) -> Option<usize> {
    events.iter().position(|event| {
        matches!(
            event,
            SessionEvent::UserMessage(message)
                if message.steering && message.text == CONTRACT_PROBE_STEER_MESSAGE
        )
    })
}

fn assistant_event_indices(events: &[SessionEvent]) -> Vec<usize> {
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| {
            matches!(event, SessionEvent::AssistantMessage(_)).then_some(index)
        })
        .collect()
}

fn has_positive_steering_update(events: &[SessionEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            SessionEvent::SteeringUpdated(update)
                if update.queued_steering > 0 || update.live_steered > 0
        )
    })
}

/// Measure steering from observed normalized turn evidence, never from the
/// `steer` command acknowledgement shape (ADR 0004).
fn measure_native_mid_turn_steering(events: &[SessionEvent]) -> bool {
    let Some(prompt_index) = prompt_event_index(events) else {
        return false;
    };
    let Some(steered_index) = steered_event_index(events) else {
        return false;
    };
    has_positive_steering_update(events)
        && steered_index > prompt_index
        && assistant_event_indices(events)
            .iter()
            .any(|index| *index > steered_index)
}

fn is_lowercase_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Why an opt-in contract probe was skipped without spawning a child.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractProbeSkipReason {
    /// The opt-in probe flag was false.
    NotConfigured,
    /// No verified pinned binary was configured or present.
    BinaryMissing,
}

impl ContractProbeSkipReason {
    /// Stable snake_case reason string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "not_configured",
            Self::BinaryMissing => "binary_missing",
        }
    }
}

impl fmt::Display for ContractProbeSkipReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Outcome of an opt-in contract probe run.
#[derive(Debug, Clone, PartialEq)]
pub enum ContractProbeOutcome {
    /// Probe completed and produced a deterministic report.
    Completed(ContractProbeReport),
    /// Probe was skipped cleanly with no spawn and no temp home.
    Skipped(ContractProbeSkipReason),
}

/// Typed contract probe failure with sanitized `Display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractProbeError {
    /// Binary resolution, ownership, permission, checksum, or version probe
    /// failed.
    Binary(OmpBinaryError),
    /// The credential-free scratch probe failed.
    Scratch(ProbeError),
    /// Child environment/argument preparation or spawn failed.
    Launch(LaunchError),
    /// Isolated probe home setup or cleanup failed.
    TempHome(ProbeTempHomeError),
    /// Loopback stub provider startup or shutdown failed.
    Stub(StubProviderError),
    /// Open handshake verification failed.
    Handshake(RpcFailure),
    /// Prompt/turn frame transport failed.
    Turn(RpcFailure),
    /// Steering measurement failed or could not be completed.
    Steering(ContractProbeSteeringError),
    /// Built-in default model verification failed.
    ModelVerification(ContractModelVerificationError),
    /// Report serialization or output verification failed.
    Output(ContractProbeOutputError),
}

impl fmt::Display for ContractProbeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Binary(error) => write!(
                formatter,
                "OMP binary verification failed: {}",
                binary_error_summary(error)
            ),
            Self::Scratch(error) => write!(
                formatter,
                "OMP scratch probe failed: {}",
                error.kind().as_str()
            ),
            Self::Launch(error) => write!(
                formatter,
                "OMP contract probe launch failed: {}",
                launch_error_summary(error)
            ),
            Self::TempHome(error) => match error {
                ProbeTempHomeError::OwnerOnly(_) => {
                    formatter.write_str("OMP contract probe home setup failed")
                }
                ProbeTempHomeError::Cleanup { .. } => {
                    formatter.write_str("OMP contract probe home cleanup failed")
                }
            },
            Self::Stub(error) => write!(formatter, "OMP contract probe stub failed: {error}"),
            Self::Handshake(error) => {
                write!(
                    formatter,
                    "OMP contract probe open handshake failed: {error}"
                )
            }
            Self::Turn(error) => write!(formatter, "OMP contract probe turn failed: {error}"),
            Self::Steering(error) => {
                write!(formatter, "OMP contract probe steering failed: {error}")
            }
            Self::ModelVerification(error) => {
                write!(formatter, "OMP default model verification failed: {error}")
            }
            Self::Output(error) => {
                write!(formatter, "OMP contract probe output failed: {error}")
            }
        }
    }
}

impl std::error::Error for ContractProbeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Binary(error) => Some(error),
            Self::Scratch(error) => Some(error),
            Self::Launch(error) => Some(error),
            Self::TempHome(error) => Some(error),
            Self::Stub(error) => Some(error),
            Self::Handshake(error) => Some(error),
            Self::Turn(error) => Some(error),
            Self::Steering(error) => Some(error),
            Self::ModelVerification(error) => Some(error),
            Self::Output(error) => Some(error),
        }
    }
}

fn binary_error_summary(error: &OmpBinaryError) -> &'static str {
    match error {
        OmpBinaryError::UnsupportedTarget { .. } => "unsupported target",
        OmpBinaryError::MissingManifestTarget { .. } => "missing manifest target",
        OmpBinaryError::TessikHomeUnset => "tessik home unset",
        OmpBinaryError::Missing { .. } => "binary missing",
        OmpBinaryError::Unreadable { .. } => "binary unreadable",
        OmpBinaryError::NotRegularFile { .. } => "not a regular file",
        OmpBinaryError::NotExecutable { .. } => "not executable",
        OmpBinaryError::WrongOwner { .. } => "wrong owner",
        OmpBinaryError::WritableByOthers { .. } => "writable by others",
        OmpBinaryError::ChecksumMismatch { .. } => "checksum mismatch",
        OmpBinaryError::VersionProbeFailed { .. } => "version probe failed",
        OmpBinaryError::VersionMismatch { .. } => "version mismatch",
    }
}

fn launch_error_summary(error: &LaunchError) -> &'static str {
    match error {
        LaunchError::Rpc(_) => "rpc spawn failed",
        LaunchError::UnsupportedProvider(_) => "unsupported provider",
        LaunchError::InvalidModel => "invalid model",
        LaunchError::InvalidThinkingLevel => "invalid thinking level",
        LaunchError::OwnerOnlyUnsupported => "owner-only permissions unsupported",
        LaunchError::TranscriptSerialization => "transcript serialization failed",
        LaunchError::SecretInArguments => "secret in arguments",
        LaunchError::ForbiddenArgument => "forbidden argument",
        _ => "launch preparation failed",
    }
}

/// Steering measurement failure during the contract turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractProbeSteeringError {
    /// The RPC `steer` command failed at the transport/protocol layer.
    Command(RpcFailure),
    /// The turn completed before any assistant stream was observed.
    StreamNotStarted,
    /// No assistant stream started before the wait expired.
    StreamTimeout,
    /// The turn did not settle before the wait expired.
    TurnTimeout,
    /// The turn failed during steering measurement.
    TurnFailed,
}

impl fmt::Display for ContractProbeSteeringError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(error) => write!(formatter, "steer command failed: {error}"),
            Self::StreamNotStarted => {
                formatter.write_str("assistant stream did not start before turn completion")
            }
            Self::StreamTimeout => {
                formatter.write_str("timed out waiting for the first assistant stream")
            }
            Self::TurnTimeout => formatter.write_str("timed out waiting for turn completion"),
            Self::TurnFailed => formatter.write_str("turn failed during steering measurement"),
        }
    }
}

impl std::error::Error for ContractProbeSteeringError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Command(error) => Some(error),
            _ => None,
        }
    }
}

/// Built-in default model verification failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractModelVerificationError {
    /// A model command or state query failed at the RPC layer.
    Rpc(RpcFailure),
    /// `get_state` resolved without a model object.
    MissingModel,
    /// Initial launch did not resolve to the expected default model.
    InitialModelMismatch { expected: &'static str },
    /// `set_model` for a default model was refused.
    SetModelRejected { expected: &'static str },
    /// After `set_model`, `get_state` resolved to another model.
    SwitchedModelMismatch { expected: &'static str },
}

impl fmt::Display for ContractModelVerificationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rpc(error) => write!(formatter, "model RPC failed: {error}"),
            Self::MissingModel => formatter.write_str("get_state did not report a model"),
            Self::InitialModelMismatch { expected } => {
                write!(formatter, "initial model did not resolve to {expected}")
            }
            Self::SetModelRejected { expected } => {
                write!(formatter, "set_model was refused for {expected}")
            }
            Self::SwitchedModelMismatch { expected } => {
                write!(formatter, "switched model did not resolve to {expected}")
            }
        }
    }
}

impl std::error::Error for ContractModelVerificationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rpc(error) => Some(error),
            _ => None,
        }
    }
}

/// Inputs for one opt-in contract probe run.
#[derive(Debug, Clone)]
pub struct ContractProbeRequest<'a> {
    /// Loaded pinned manifest plus raw-byte SHA-256.
    pub manifest: &'a LoadedOmpManifest,
    /// Absolute Tessik state home (`TESSIK_HOME`).
    pub tessik_home: &'a Path,
    /// Hub executable path used for bundled resource resolution.
    pub hub_exe: &'a Path,
    /// Explicit OMP binary override; `None` falls back to `TESSIK_OMP_BIN`.
    pub override_path: Option<&'a Path>,
    /// Explicit target triple; `None` uses the current host target.
    pub target: Option<&'a str>,
    /// Ambient environment snapshot; `None` reads the process environment.
    pub ambient: Option<&'a BTreeMap<OsString, OsString>>,
    /// Injectable RPC framing and timeout limits.
    pub limits: RpcLimits,
    /// Opt-in flag; false skips cleanly with `NotConfigured`.
    pub enabled: bool,
    /// When true, an absent verified binary skips cleanly with `BinaryMissing`.
    pub skip_when_binary_missing: bool,
}

impl<'a> ContractProbeRequest<'a> {
    /// Construct an enabled request with process-environment defaults.
    pub fn new(
        manifest: &'a LoadedOmpManifest,
        tessik_home: &'a Path,
        hub_exe: &'a Path,
        limits: RpcLimits,
    ) -> Self {
        Self {
            manifest,
            tessik_home,
            hub_exe,
            override_path: None,
            target: None,
            ambient: None,
            limits,
            enabled: true,
            skip_when_binary_missing: false,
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

    /// Set the target triple used for manifest lookup and binary verification.
    pub fn with_target(mut self, target: Option<&'a str>) -> Self {
        self.target = target;
        self
    }

    /// Set whether the opt-in contract probe is configured/enabled.
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Set whether a missing binary skips cleanly instead of erroring.
    pub fn with_skip_when_binary_missing(mut self, skip: bool) -> Self {
        self.skip_when_binary_missing = skip;
        self
    }
}

/// Run the opt-in pinned-binary contract probe.
///
/// Order: clean opt-in skip -> resolve/verify pinned binary and `--version` ->
/// credential-free scratch probe -> loopback `auth: none` stub -> isolated
/// owner-only probe home with `0600` `models.yml` -> real child/stdio RPC
/// open handshake -> default model verification -> scripted prompt with held
/// provider stream and mid-turn `steer` -> normalized report. The child is
/// always disposed and the temporary home removed on every path.
pub fn run_contract_probe(
    request: ContractProbeRequest<'_>,
) -> Result<ContractProbeOutcome, ContractProbeError> {
    if !request.enabled {
        return Ok(ContractProbeOutcome::Skipped(
            ContractProbeSkipReason::NotConfigured,
        ));
    }

    let target = match request.target {
        Some(target) => target.to_string(),
        None => match current_target() {
            Some(target) => target.to_string(),
            None => {
                return Err(ContractProbeError::Binary(
                    OmpBinaryError::UnsupportedTarget {
                        target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
                    },
                ));
            }
        },
    };

    let env_override: Option<PathBuf> = if request.override_path.is_none() {
        omp_bin_env_override(request.ambient)
    } else {
        None
    };
    let override_path = request.override_path.or(env_override.as_deref());

    let inputs = ResolutionInputs {
        manifest: &request.manifest.manifest,
        override_path,
        tessik_home: request.tessik_home,
        hub_exe: request.hub_exe,
        target: &target,
    };
    let launch = match OmpLaunch::prepare(&inputs) {
        Ok(launch) => launch,
        Err(OmpBinaryError::Missing { .. }) if request.skip_when_binary_missing => {
            return Ok(ContractProbeOutcome::Skipped(
                ContractProbeSkipReason::BinaryMissing,
            ));
        }
        Err(error) => return Err(ContractProbeError::Binary(error)),
    };
    let binary = launch.into_binary();
    let model = probe_model().map_err(ContractProbeError::Launch)?;

    run_scratch_probe(
        &binary,
        request.tessik_home,
        &model,
        &request.limits,
        request.ambient,
    )
    .map_err(ContractProbeError::Scratch)?;

    let mut stub = LoopbackStubProvider::start().map_err(ContractProbeError::Stub)?;
    let models_yml = render_models_yml(&stub.v1_base_url(), &stub.base_url());
    let mut home = ProbeHome::create_with_models(request.tessik_home, &model, Some(&models_yml))
        .map_err(ContractProbeError::TempHome)?;
    let outcome = run_contract_probe_in_home(
        &binary,
        &home,
        &stub,
        &model,
        &request.manifest.sha256,
        request.ambient,
        &request.limits,
    );
    let cleanup = home.cleanup();
    let stop = stub.stop();
    match (outcome, cleanup, stop) {
        (Ok(report), Ok(()), Ok(())) => Ok(ContractProbeOutcome::Completed(report)),
        (Ok(_), Err(error), _) => Err(ContractProbeError::TempHome(error)),
        (Ok(_), Ok(()), Err(error)) => Err(ContractProbeError::Stub(error)),
        (Err(error), _, _) => Err(error),
    }
}

fn probe_model() -> Result<SessionModel, LaunchError> {
    SessionModel::new(
        Provider::Deepseek,
        "deepseek-v4-flash",
        ThinkingLevel::High.as_str(),
    )
}

fn render_models_yml(v1_base_url: &str, provider_base_url: &str) -> String {
    format!(
        "providers:\n  deepseek:\n    baseUrl: \"{v1_base_url}\"\n    auth: none\n  zai:\n    baseUrl: \"{provider_base_url}\"\n    auth: none\n"
    )
}

fn run_contract_probe_in_home(
    binary: &crate::omp::VerifiedOmpBinary,
    home: &ProbeHome,
    stub: &LoopbackStubProvider,
    model: &SessionModel,
    manifest_sha256: &str,
    ambient: Option<&BTreeMap<OsString, OsString>>,
    limits: &RpcLimits,
) -> Result<ContractProbeReport, ContractProbeError> {
    let ambient_snapshot: BTreeMap<OsString, OsString> = match ambient {
        Some(ambient) => ambient.clone(),
        None => std::env::vars_os().collect(),
    };
    let env = build_probe_environment(
        &ambient_snapshot,
        home.home_dir(),
        home.coding_agent_dir(),
        model,
    )
    .map_err(ContractProbeError::Launch)?;
    let args = build_launch_args(
        &LaunchArgPaths {
            cwd: home.cwd(),
            native_session_dir: home.session_dir(),
            prompt_path: home.prompt_path(),
            overlay_path: home.overlay_path(),
            model,
            profile: SessionProfile::mind(),
        },
        None,
    )
    .map_err(ContractProbeError::Launch)?;

    let mut command = Command::new(&binary.path);
    command.current_dir(home.cwd());
    command.env_clear();
    command.envs(env);
    command.args(args);

    let connection = RpcConnection::spawn(command, limits.clone(), Redactor::default())
        .map_err(|failure| ContractProbeError::Launch(LaunchError::Rpc(failure)))?;
    let guard = ConnectionGuard::new(connection);
    let connection = guard.connection();

    perform_probe_handshake(connection, limits, &probe_host_tool_definition())
        .map_err(ContractProbeError::Handshake)?;
    let verified_default_models = verify_default_models(connection)?;

    let mut normalizer = SessionNormalizer::new("contract-probe".to_string(), Redactor::default());
    let mut events = Vec::new();
    let mut turn_state = TurnState::default();
    let timeout = limits.control_command_timeout;

    connection
        .send_prompt(CONTRACT_PROBE_PROMPT)
        .map_err(ContractProbeError::Turn)?;
    let _ = pump_turn_frames(
        connection,
        &mut normalizer,
        &mut events,
        &mut turn_state,
        timeout,
        |events, _state| {
            events.iter().any(|event| {
                matches!(
                    event,
                    SessionEvent::AssistantDelta(_)
                        | SessionEvent::ThinkingDelta(_)
                        | SessionEvent::AssistantMessage(_)
                )
            })
        },
    )
    .map_err(ContractProbeError::Turn)?;
    let stream_observed = events.iter().any(|event| {
        matches!(
            event,
            SessionEvent::AssistantDelta(_)
                | SessionEvent::ThinkingDelta(_)
                | SessionEvent::AssistantMessage(_)
        )
    });
    if !stream_observed {
        let reason = if turn_state.turn_complete {
            ContractProbeSteeringError::StreamNotStarted
        } else {
            ContractProbeSteeringError::StreamTimeout
        };
        return Err(ContractProbeError::Steering(reason));
    }

    connection
        .steer(CONTRACT_PROBE_STEER_MESSAGE)
        .map_err(|failure| {
            ContractProbeError::Steering(ContractProbeSteeringError::Command(failure))
        })?;
    stub.release_first_stream();
    let _ = pump_turn_frames(
        connection,
        &mut normalizer,
        &mut events,
        &mut turn_state,
        timeout,
        |_events, state| state.turn_complete,
    )
    .map_err(ContractProbeError::Turn)?;
    if !turn_state.turn_complete {
        return Err(ContractProbeError::Steering(
            ContractProbeSteeringError::TurnTimeout,
        ));
    }
    if turn_state.turn_failed {
        return Err(ContractProbeError::Steering(
            ContractProbeSteeringError::TurnFailed,
        ));
    }

    let native_mid_turn_steering = measure_native_mid_turn_steering(&events);
    let report = ContractProbeReport {
        manifest_sha256: manifest_sha256.to_string(),
        omp_version: binary.version.clone(),
        protocol: CONTRACT_PROBE_PROTOCOL,
        capabilities: MeasuredCapabilities {
            native_mid_turn_steering,
        },
        verified_default_models,
        events,
    };
    let _ = serialize_contract_probe_report(&report).map_err(ContractProbeError::Output)?;
    guard.dispose();
    Ok(report)
}

struct ConnectionGuard {
    connection: Option<RpcConnection>,
}

impl ConnectionGuard {
    fn new(connection: RpcConnection) -> Self {
        Self {
            connection: Some(connection),
        }
    }

    fn connection(&self) -> &RpcConnection {
        self.connection
            .as_ref()
            .expect("contract probe connection is live until dispose")
    }

    fn dispose(mut self) {
        if let Some(connection) = self.connection.take() {
            connection.dispose();
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            connection.dispose();
        }
    }
}

fn verify_default_models(connection: &RpcConnection) -> Result<Vec<String>, ContractProbeError> {
    let initial = get_state_response(connection)?;
    check_model(
        &initial,
        "deepseek",
        "deepseek-v4-flash",
        CONTRACT_PROBE_DEFAULT_MODEL_IDS[0],
        true,
    )?;

    switch_model(
        connection,
        "zai",
        "glm-5.3-flashx",
        CONTRACT_PROBE_DEFAULT_MODEL_IDS[1],
    )?;
    let switched = get_state_response(connection)?;
    check_model(
        &switched,
        "zai",
        "glm-5.3-flashx",
        CONTRACT_PROBE_DEFAULT_MODEL_IDS[1],
        false,
    )?;

    switch_model(
        connection,
        "deepseek",
        "deepseek-v4-flash",
        CONTRACT_PROBE_DEFAULT_MODEL_IDS[0],
    )?;
    let restored = get_state_response(connection)?;
    check_model(
        &restored,
        "deepseek",
        "deepseek-v4-flash",
        CONTRACT_PROBE_DEFAULT_MODEL_IDS[0],
        false,
    )?;

    Ok(CONTRACT_PROBE_DEFAULT_MODEL_IDS
        .iter()
        .map(|id| (*id).to_string())
        .collect())
}

fn get_state_response(connection: &RpcConnection) -> Result<Value, ContractProbeError> {
    let frame = connection.get_state().map_err(|failure| {
        ContractProbeError::ModelVerification(ContractModelVerificationError::Rpc(failure))
    })?;
    if response_success(&frame) != Some(true) {
        return Err(ContractProbeError::ModelVerification(
            ContractModelVerificationError::Rpc(RpcFailure::Protocol {
                failure: ProtocolFailure::ControlRefused {
                    command: GET_STATE_FRAME_TYPE,
                },
            }),
        ));
    }
    Ok(frame)
}

fn switch_model(
    connection: &RpcConnection,
    provider: &str,
    model_id: &str,
    expected: &'static str,
) -> Result<(), ContractProbeError> {
    let response = connection
        .set_model(provider, model_id)
        .map_err(|failure| {
            ContractProbeError::ModelVerification(ContractModelVerificationError::Rpc(failure))
        })?;
    if response_success(&response) != Some(true) {
        return Err(ContractProbeError::ModelVerification(
            ContractModelVerificationError::SetModelRejected { expected },
        ));
    }
    Ok(())
}

fn check_model(
    frame: &Value,
    provider: &str,
    model_id: &str,
    expected: &'static str,
    initial: bool,
) -> Result<(), ContractProbeError> {
    let payload = response_payload(frame);
    let Some(model) = payload.get("model").and_then(Value::as_object) else {
        return Err(ContractProbeError::ModelVerification(
            ContractModelVerificationError::MissingModel,
        ));
    };
    let actual_provider = model.get("provider").and_then(Value::as_str);
    let actual_id = model
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| model.get("modelId").and_then(Value::as_str));
    if actual_provider != Some(provider) || actual_id != Some(model_id) {
        let error = if initial {
            ContractModelVerificationError::InitialModelMismatch { expected }
        } else {
            ContractModelVerificationError::SwitchedModelMismatch { expected }
        };
        return Err(ContractProbeError::ModelVerification(error));
    }
    Ok(())
}

fn response_success(frame: &Value) -> Option<bool> {
    frame.get("success").and_then(Value::as_bool)
}

#[derive(Debug, Default)]
struct TurnState {
    turn_complete: bool,
    turn_failed: bool,
}

fn pump_turn_frames(
    connection: &RpcConnection,
    normalizer: &mut SessionNormalizer,
    events: &mut Vec<SessionEvent>,
    state: &mut TurnState,
    timeout: Duration,
    mut should_stop: impl FnMut(&[SessionEvent], &TurnState) -> bool,
) -> Result<bool, RpcFailure> {
    let deadline = Instant::now().checked_add(timeout);
    loop {
        if should_stop(events, state) {
            return Ok(true);
        }
        let remaining = match deadline {
            Some(deadline) => {
                let now = Instant::now();
                if now >= deadline {
                    return Ok(false);
                }
                deadline.saturating_duration_since(now)
            }
            None => timeout,
        };
        match connection.recv_frame_timeout(remaining) {
            Ok(Some(frame)) => process_turn_frame(&frame, normalizer, events, state),
            Ok(None) => return Ok(false),
            Err(failure) => return Err(failure),
        }
    }
}

fn process_turn_frame(
    frame: &Value,
    normalizer: &mut SessionNormalizer,
    events: &mut Vec<SessionEvent>,
    state: &mut TurnState,
) {
    let frame_type = frame.get("type").and_then(Value::as_str);
    if frame_type == Some(PROMPT_RESULT_FRAME_TYPE) {
        let failed = frame.get("status").and_then(Value::as_str) == Some("error");
        let settled = frame.get(SESSION_SETTLED_FIELD).and_then(Value::as_bool) == Some(true);
        if failed || settled {
            state.turn_complete = true;
        }
    }
    // OMP emits `turn_end` after each assistant model step, including when a
    // queued mid-turn steer will start another step in the same agent run.
    // Only agent/session completion ends the probe turn.
    if matches!(
        frame_type,
        Some(AGENT_END_FRAME_TYPE) | Some(SESSION_SETTLED_FRAME_TYPE)
    ) {
        state.turn_complete = true;
    }
    let batch = normalizer.normalize(frame);
    for event in batch.events {
        if matches!(event, SessionEvent::TurnFailed(_)) {
            state.turn_failed = true;
        }
        events.push(event);
    }
}
