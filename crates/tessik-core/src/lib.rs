//! Pure domain layer of Tessik.
//!
//! `tessik-core` owns domain types, validation, transition gates,
//! derived-state queries, classification, prompt/tool catalogs, host-tool
//! gates, and policy. It stays pure and clock-injected: no filesystem,
//! network, process, keychain, or ambient time/ID I/O. `tessik-store`
//! executes validated commands and queries; `tessik-hub` owns transport and
//! process concerns (ADR 0001, 0002, 0004, 0005, 0007, 0008, 0012).
//!
//! Reserved for later specs; this crate intentionally defines no behavior yet.

/// Maximum HTTP request body size accepted by the Hub (1 MiB).
pub const MAX_HTTP_BODY_BYTES: usize = 1_048_576;
/// Default number of events returned by `GET /api/events`.
pub const DEFAULT_EVENTS_LIMIT: u32 = 100;
/// Maximum number of events returned by `GET /api/events`.
pub const MAX_EVENTS_LIMIT: u32 = 500;
