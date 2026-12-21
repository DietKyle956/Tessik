//! Pinned OMP binary manifest, resolution, verification, and launch probe.

pub mod binary;
pub mod hash;
pub mod manifest;

pub use binary::{
    OmpBinary, OmpBinaryError, OmpLaunch, ResolutionInputs, VerifiedOmpBinary, current_target,
    prepare_from_env, resolve_from_env,
};
pub use hash::{sha256_file, sha256_hex};
pub use manifest::{
    OMP_MANIFEST_PATH, OmpCapabilities, OmpManifest, OmpManifestError, OmpTarget, SUPPORTED_TARGETS,
};
