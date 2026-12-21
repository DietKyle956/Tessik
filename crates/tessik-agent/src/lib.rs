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
//! contract primitives (limits and raw frame codec).

pub mod omp;
pub mod rpc;
