//! Persistence layer of Tessik.
//!
//! `tessik-store` exclusively owns SQLite and hand-written SQL, one writer
//! thread with a read-only pool, commit-then-emit transactions, and embedded
//! forward-only migrations under `<TESSIK_HOME>/hub.db`. Domain validation
//! stays in `tessik-core`; store methods execute validated commands and
//! queries (ADR 0001, 0002).
//!
//! Reserved for later specs; this crate intentionally defines no behavior yet.
