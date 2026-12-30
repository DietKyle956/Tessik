//! Usage ledger event (ADR 0005, TES-87).
//!
//! One compact `usage_recorded` Event commits together with its
//! `usage_events` ledger row. The payload carries the row's attribution and
//! measured facts; absent cost, reasoning, and context values stay absent
//! rather than being defaulted to zero, and a measured zero stays zero.

use serde::{Deserialize, Serialize};
use typeshare::{U53, typeshare};

use crate::{EntityId, EventActor, EventRefs, ModelRole, Provider, Sequence, Timestamp};

/// Wire event type string for the durable `usage_recorded` event.
pub const EVENT_USAGE_RECORDED: &str = "usage_recorded";

/// Payload for the durable `usage_recorded` event.
///
/// Attribution comes from the resolved Session model and role. Required token
/// counts are always present; optional message, purpose, reasoning, context,
/// and cost fields are omitted when absent and never defaulted to zero, so a
/// measured zero stays distinguishable from an absent value. Session, Project,
/// Task, and Drone references travel in the event's entity refs, not here.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRecordedPayload {
    /// Usage ledger row id.
    pub usage_id: EntityId,
    /// Model role the usage is attributed to.
    pub role: ModelRole,
    /// Provider that served the request.
    pub provider: Provider,
    /// Model id that served the request.
    pub model_id: String,
    /// Assistant message id for OMP rows; absent for Sub-Mind rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<EntityId>,
    /// Sub-Mind typed-question purpose; absent for every other row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// Input tokens consumed by the request.
    pub input_tokens: U53,
    /// Output tokens produced by the model.
    pub output_tokens: U53,
    /// Tokens read from the provider prompt cache.
    pub cache_read_tokens: U53,
    /// Tokens written to the provider prompt cache.
    pub cache_write_tokens: U53,
    /// Total tokens reported by the provider.
    pub total_tokens: U53,
    /// Reasoning tokens when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<U53>,
    /// Context window tokens when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<U53>,
    /// Input cost in USD when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_input_usd: Option<f64>,
    /// Output cost in USD when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_output_usd: Option<f64>,
    /// Cache-read cost in USD when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_cache_read_usd: Option<f64>,
    /// Cache-write cost in USD when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_cache_write_usd: Option<f64>,
    /// Total cost in USD when reported; omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_total_usd: Option<f64>,
}

/// Wire shape of the durable `usage_recorded` event.
///
/// The generic [`Event`](crate::Event) wire envelope carries the same flat
/// payload fields; this specialized type makes the event schema explicit for
/// clients and fixtures.
#[typeshare]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRecordedEvent {
    pub seq: Sequence,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: EventActor,
    pub created_at: Timestamp,
    pub refs: EventRefs,
    pub payload: UsageRecordedPayload,
}
