//! Shared connectivity primitives for the Hub, relay, and phone transport.
//!
//! `tessik-connect` owns transport primitives shared between the paired TLS
//! listener, the relay tunnel, and phone authentication. It depends only on
//! `tessik-contract` and never imports domain or record logic. `tessik-relay`
//! depends only on contract/connect primitives (ADR 0001, 0003, 0011).
//!
//! Reserved for connectivity specs; this crate intentionally defines no
//! behavior yet.

/// Transport primitives: paired TLS, relay tunnel, and phone auth.
///
/// Reserved for connectivity specs.
pub mod transport {}
