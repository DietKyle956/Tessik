//! Pinned OMP binary manifest, resolution, verification, and launch probe.

pub mod binary;
pub mod manifest;

pub use binary::{
    OmpBinary, OmpBinaryError, OmpLaunch, ResolutionInputs, VerifiedOmpBinary, current_target,
    prepare_from_env, resolve_from_env,
};
pub use manifest::{
    OMP_MANIFEST_PATH, OmpCapabilities, OmpManifest, OmpManifestError, OmpTarget, SUPPORTED_TARGETS,
};
