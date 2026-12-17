//! OMP runtime and agent authority boundary.
//!
//! `tessik-agent` owns every OMP child process, verification, RPC framing,
//! isolation, redaction, normalization, and lifecycle. Raw OMP events never
//! leave this crate; they are normalized into the single `tessik-contract`
//! `SessionEvent` union. The OMP adapter boundary belongs to TES-24
//! (ADR 0001, 0004).
//!
//! Reserved for later specs; this crate intentionally defines no behavior yet.

/// OMP adapter boundary.
///
/// Placeholder for the OMP integration owned by TES-24.
pub mod adapter {}
