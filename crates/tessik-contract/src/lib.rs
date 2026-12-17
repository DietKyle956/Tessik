//! Wire contract shared by the Hub, Views, relay, CLI, and generated
//! TypeScript/Swift clients.
//!
//! `tessik-contract` is the single source of truth for protocol version,
//! wire types, error codes, and canonical JSON fixtures. No second
//! hand-written wire schema exists in TypeScript, Swift, relay, CLI, or
//! fixtures (ADR 0003).
//!
//! Wire conventions:
//!
//! - JSON field names are camelCase; event type strings are snake_case.
//! - Discriminated unions use adjacent `{type, content}` tagging; untagged
//!   enums and non-string map keys are not used.
//! - Timestamps are RFC3339 UTC strings; entity IDs are UUIDv7 strings;
//!   keys and signatures are base64url strings.
//! - Clients ignore unknown JSON fields. Minor protocol versions are
//!   additive only; a differing major version is `protocol_incompatible`.
//!
//! Canonical fixtures live under `contract/fixtures/` as compact single-line
//! JSON with alphabetically sorted keys and a trailing newline. Generated
//! outputs (`desktop/ui/src/contract/generated.ts` and
//! `ios/Sources/TessikContract/Generated.swift`) are produced by `xtask gen`
//! and must never be hand-edited.

use serde::{Deserialize, Serialize};
use typeshare::typeshare;

/// Current protocol version as `major.minor.patch`.
pub const PROTOCOL_VERSION: &str = "1.0.0";

/// RFC3339 UTC timestamp string.
#[typeshare]
pub type Timestamp = String;

/// Opaque entity identifier string (UUIDv7).
#[typeshare]
pub type EntityId = String;

/// Base64url-encoded key or signature bytes.
#[typeshare]
pub type Base64Url = String;

/// Unauthenticated protocol metadata returned by `GET /api/meta`.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaResponse {
    pub hub_name: String,
    pub protocol_version: String,
}

/// Stable contract error codes. New codes are additive within a major
/// version; clients treat an unknown code as a generic error.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidCommand,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    ProtocolIncompatible,
    RateLimited,
    Internal,
}

/// Error detail carried inside [`ErrorEnvelope`].
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub retryable: bool,
}

/// Single error envelope used by HTTP errors and non-fatal WebSocket errors.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}
