//! OMP runtime and agent authority boundary.
//!
//! `tessik-agent` owns every OMP child process, verification, RPC framing,
//! isolation, redaction, normalization, and lifecycle. Raw OMP events never
//! leave this crate; they are normalized into the single `tessik-contract`
//! `SessionEvent` union. The OMP adapter boundary belongs to TES-24
//! (ADR 0001, 0004).
//!
//! This crate currently implements pinned OMP binary manifest parsing,
//! resolution, verification, the startup version probe, and the OMP RPC v2
//! transport layer: injectable limits, protocol frame types and chunk codec,
//! typed failures, framed JSONL encoding and chunked reassembly, bounded
//! inbound/outbound queues with backpressure, the child-pipe connection layer
//! with pending-request correlation and stderr draining, and the scripted
//! stand-in binary used by tests.

pub mod host_tool;
pub mod launch;
pub mod lifecycle;
pub mod normalize;
pub mod omp;
pub mod rpc;
pub mod session;

pub use host_tool::{HostToolCancelReason, HostToolErrorCode, HostToolFailure};
pub use lifecycle::{
    HUB_SHUTDOWN_WINDOW, LeftoverWarning, LifecycleError, LifecycleRegistry, LifecycleState,
    ShutdownReport,
};
pub use session::{
    Session, SessionClock, SessionClockError, SessionCommandError, SessionEventError, SessionState,
    SessionSubscription, SessionTargetOutcome, SteerOutcome, SystemClock, UsageRecorder,
};
