//! Pinned OMP binary manifest, resolution, verification, launch probe, and
//! cached startup capability probe.

pub mod binary;
pub mod cache;
pub mod contract;
pub mod hash;
pub mod manifest;
pub(crate) mod owner_only;
pub mod probe;

pub use binary::{
    OmpBinary, OmpBinaryError, OmpLaunch, ResolutionInputs, VerifiedOmpBinary, current_target,
    prepare_from_env, resolve_from_env,
};
pub use cache::{
    ProbeCacheEntry, ProbeCacheError, probe_cache_path, read_probe_cache, write_probe_cache,
};
pub use contract::{
    CONTRACT_PROBE_DEFAULT_MODEL_IDS, CONTRACT_PROBE_PROMPT, CONTRACT_PROBE_PROTOCOL,
    CONTRACT_PROBE_STEER_MESSAGE, ContractModelVerificationError, ContractProbeError,
    ContractProbeOutcome, ContractProbeOutputError, ContractProbeReport, ContractProbeRequest,
    ContractProbeSkipReason, ContractProbeSteeringError, LoopbackStubProvider,
    MeasuredCapabilities, StubProviderError, StubRequest, omp_bin_env_override, run_contract_probe,
    serialize_contract_probe_report, verify_contract_probe_output,
};
pub use hash::{sha256_file, sha256_hex};
pub use manifest::{
    LoadedOmpManifest, OMP_MANIFEST_PATH, OmpCapabilities, OmpManifest, OmpManifestError,
    OmpTarget, PINNED_OMP_MANIFEST_BYTES, SUPPORTED_TARGETS, load_manifest_bytes,
    load_manifest_file, load_pinned_manifest,
};
pub use owner_only::OwnerOnlyError;
pub use probe::{
    PROBE_HOST_TOOL_NAME, ProbeError, ProbeErrorKind, ProbeReport, ProbeTempHomeError,
    ScratchProbeReport, StartupProbeRequest, probe_host_tool_definition, run_scratch_probe,
    run_startup_probe,
};
