//! Minimal-dependency opaque relay tunnel.
//!
//! `tessik-relay` is reserved for connectivity/push specs. It may depend only
//! on `tessik-contract` and `tessik-connect` primitives and never imports
//! domain or record logic; the relay never terminates inner TLS or sees
//! request or frame plaintext (ADR 0001, 0003, 0011).
//!
//! Reserved for later specs; this crate intentionally defines no behavior yet.
