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
