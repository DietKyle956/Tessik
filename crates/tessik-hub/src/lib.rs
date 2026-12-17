//! Tessik Hub process.
//!
//! `tessik-hub` owns the loopback HTTP/WS server, paired TLS listener, git
//! and worktree operations behind seams, keychain access, credential
//! verification, sync workers, local check execution, relay tunnel, and OMP
//! child supervision (ADR 0001, 0008, 0009, 0011, 0012).
//!
//! Reserved for later specs; this crate intentionally defines no behavior yet.
