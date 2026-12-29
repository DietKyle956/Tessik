//! Sub-Mind one-shot answers and abstention reasons (ADR 0005).
//!
//! Sub-Mind is a bounded one-shot typed-question caller, not an OMP Session:
//! it never throws to callers and never pauses a seat. Every call returns one
//! [`SubMindAnswer`] whose `outcome` is `answered`, `abstained`, or `failed`.
//! Outcome wire values are snake_case; reason wire values follow the exact
//! ADR 0005 labels, including the hyphenated `no-model` and `key-rejected`.
//! Absent optional values stay absent on the wire rather than being defaulted.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use typeshare::typeshare;

/// Outcome of one bounded Sub-Mind call (ADR 0005).
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubMindOutcome {
    /// The model returned an answer from the closed option set.
    Answered,
    /// The model abstained using the question's declared abstention option.
    Abstained,
    /// The call failed; `reason` carries the typed machine reason.
    Failed,
}

impl SubMindOutcome {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::Abstained => "abstained",
            Self::Failed => "failed",
        }
    }

    /// Parse a canonical wire label, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "answered" => Some(Self::Answered),
            "abstained" => Some(Self::Abstained),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

impl FromStr for SubMindOutcome {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown sub-mind outcome: {value}"))
    }
}

/// Typed machine reason for a Sub-Mind abstention or failure (ADR 0005).
///
/// Wire labels are exactly the ADR 0005 set: `no-model`,
/// `provider_unavailable`, `timeout`, `rate_limited`, `key-rejected`,
/// `schema`, and `aborted`. The hyphenated labels keep their explicit serde
/// renames because snake_case renaming would produce underscores.
#[typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubMindReason {
    /// No Sub-Mind model is configured.
    #[serde(rename = "no-model")]
    NoModel,
    /// The configured provider could not serve the call.
    ProviderUnavailable,
    /// The call exceeded its bounded time budget.
    Timeout,
    /// The provider rate-limited the call.
    RateLimited,
    /// The provider rejected the configured key.
    #[serde(rename = "key-rejected")]
    KeyRejected,
    /// The answer did not match the question's declared schema.
    Schema,
    /// The call was aborted before completion.
    Aborted,
}

impl SubMindReason {
    /// Canonical lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoModel => "no-model",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::Timeout => "timeout",
            Self::RateLimited => "rate_limited",
            Self::KeyRejected => "key-rejected",
            Self::Schema => "schema",
            Self::Aborted => "aborted",
        }
    }

    /// Parse a canonical wire label, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "no-model" => Some(Self::NoModel),
            "provider_unavailable" => Some(Self::ProviderUnavailable),
            "timeout" => Some(Self::Timeout),
            "rate_limited" => Some(Self::RateLimited),
            "key-rejected" => Some(Self::KeyRejected),
            "schema" => Some(Self::Schema),
            "aborted" => Some(Self::Aborted),
            _ => None,
        }
    }
}

impl FromStr for SubMindReason {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown sub-mind reason: {value}"))
    }
}

/// One bounded Sub-Mind answer (ADR 0005).
///
/// `value` always carries the answered or abstained option; a failed call
/// returns the question's declared abstention with the typed reason.
/// `reason` carries the typed machine reason for an abstention or failure
/// and is absent when the model answered. Unknown JSON fields are ignored
/// on decode.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubMindAnswer {
    /// Answered or abstained option value; a failed call carries the
    /// question's declared abstention.
    pub value: String,
    /// Outcome of the one-shot call.
    pub outcome: SubMindOutcome,
    /// Typed machine reason for an abstention or failure; absent when answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<SubMindReason>,
}
