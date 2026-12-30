//! Tessik Hub process.
//!
//! `tessik-hub` owns the loopback HTTP/WS server, paired TLS listener, git
//! and worktree operations behind seams, keychain access, credential
//! verification, sync workers, local check execution, relay tunnel, and OMP
//! child supervision (ADR 0001, 0008, 0009, 0011, 0012).
//!
//! This crate currently implements the hub foreground lifecycle: home and
//! lock handling, configuration, bootstrap token, and the loopback server.

pub mod artifacts;
pub mod card_frame;
pub mod config;
pub mod cutoffs;
pub mod effects;
pub mod error;
pub mod home;
pub mod keychain;
pub mod logging;
pub mod provider_keys;
mod provider_status;
pub mod publisher;
pub mod repository;
pub mod runtime;
pub mod server;
pub mod session_roles;
pub mod token;
pub mod usage;
pub mod ws;
