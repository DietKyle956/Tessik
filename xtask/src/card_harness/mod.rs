//! End-to-end Card harness checks for `cargo xtask card-harness --check`.
//!
//! The harness boots a real ephemeral `tessik-hub` against a temporary home,
//! seeds Cards and Artifacts through the durable store before startup, then
//! verifies the authenticated HTTP Card/thread/artifact surface, compact
//! events, Activity visibility, the minimal reference host page, and clean
//! teardown.

pub mod checks;
pub mod http;
pub mod hub;
pub mod reference_host;

pub use checks::{
    CheckPhase, CheckReport, Harness, HarnessCheck, HarnessError, baseline_checks, run,
    run_in_repo_root, run_with_checks,
};
pub use hub::{HarnessFixtures, HubInfo, Sandbox, find_hub_binary};
pub use reference_host::{HostMount, ReferenceHost, ReferenceHostError};
