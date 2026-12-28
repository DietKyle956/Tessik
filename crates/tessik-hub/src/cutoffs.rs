//! Hub turn cut-off wiring seam (ADR 0005, TES-80).
//!
//! The future Session runtime calls [`TurnCutoffService`] when a turn fails
//! or before any provider request is attempted. Classification stays pure in
//! `tessik-core`; this module commits the durable `turn_cutoffs` row and its
//! Activity-visible event through `tessik-store`, then publishes the committed
//! events through the Hub [`EventPublisher`] while holding the shared command
//! lock so live delivery remains ordered. Error prose is never accepted here.

use std::fmt;
use std::sync::Arc;

use tessik_contract::{CutoffKind, Provider};
use tessik_core::keychain::Keychain;
use tessik_core::{
    CutoffFields, ProviderKeyState, classify_pre_request_key_state, classify_turn_cutoff,
    provider_key_account,
};
use tessik_store::{OpenTurnCutoffInput, Store, StoreError, StoredEvent, TurnCutoffOutcome};

use crate::provider_status::{KeychainPresence, keychain_presence, project_provider_status};
use crate::publisher::EventPublisher;
use crate::server::event_from_stored;

/// Intentional sentinel `stop_reason` for pre-request cut-offs.
///
/// A pre-request key check runs before any provider request, so no adapter
/// `stopReason` exists. The contract and store schema require a non-null
/// `stop_reason` string, so this empty string represents that absence; it is
/// never a classified failed-turn stop reason.
pub const PRE_REQUEST_STOP_REASON: &str = "";

/// Input describing one failed turn to classify and record as a cut-off.
///
/// The raw typed adapter fields mirror `SessionTurnFailed`, with the
/// adapter-attributed persisted user message id as `failed_message_id`.
/// Provider error prose is deliberately absent from this type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedTurnCutoffInput {
    pub session_id: String,
    pub project_id: Option<String>,
    pub task_id: Option<String>,
    pub drone_id: Option<String>,
    pub card_id: Option<String>,
    pub stop_reason: String,
    pub error_status: Option<u16>,
    pub error_id: Option<u64>,
    pub retryable: Option<bool>,
    pub failed_message_id: Option<String>,
    pub key_state: ProviderKeyState,
    pub created_at_ms: i64,
}

/// Input for the pre-request key state check.
///
/// The selected chat provider's key state is derived from the injected
/// keychain seam and stored sanitized `provider_status` setting. A pre-request
/// cut-off never reached a provider request or adapter, so no raw adapter
/// `stopReason` exists; the stored `stop_reason` uses the intentional
/// [`PRE_REQUEST_STOP_REASON`] empty-string sentinel because the contract and
/// schema require a non-null string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreRequestCutoffInput {
    pub session_id: String,
    pub project_id: Option<String>,
    pub task_id: Option<String>,
    pub drone_id: Option<String>,
    pub card_id: Option<String>,
    pub failed_message_id: Option<String>,
    pub provider: Provider,
    pub created_at_ms: i64,
}

/// Session, target, and attribution fields shared by both cut-off inputs
/// when opening a durable cut-off.
struct CutoffScope {
    session_id: String,
    project_id: Option<String>,
    task_id: Option<String>,
    drone_id: Option<String>,
    card_id: Option<String>,
    failed_message_id: Option<String>,
    created_at_ms: i64,
}

impl CutoffScope {
    fn into_open_input(
        self,
        kind: CutoffKind,
        stop_reason: String,
        error_status: Option<u16>,
        error_id: Option<u64>,
        retryable: Option<bool>,
    ) -> OpenTurnCutoffInput {
        OpenTurnCutoffInput {
            session_id: self.session_id,
            project_id: self.project_id,
            task_id: self.task_id,
            drone_id: self.drone_id,
            kind,
            stop_reason,
            error_status,
            error_id,
            retryable,
            failed_message_id: self.failed_message_id,
            card_id: self.card_id,
            created_at_ms: self.created_at_ms,
        }
    }
}

/// Typed refusal or store failure from the Hub cut-off service.
#[derive(Debug)]
pub enum TurnCutoffError {
    /// Another open cut-off or a repeated transition conflicts with the
    /// requested write. Nothing was written or published.
    Conflict,
    /// The selected provider has no V1 chat keychain account.
    UnsupportedProvider,
    /// Stored provider status settings are malformed.
    MalformedStoredSettings,
    /// A committed event could not be converted to its wire shape.
    EventConversion,
    /// A blocking store or keychain worker failed.
    TaskFailed,
    /// The store refused the operation.
    Store(StoreError),
}

impl TurnCutoffError {
    /// Human-readable, payload-free message for this failure.
    pub const fn message(&self) -> &'static str {
        match self {
            Self::Conflict => "turn cutoff conflicts with current state",
            Self::UnsupportedProvider => "provider has no chat keychain account",
            Self::MalformedStoredSettings => "stored provider status is malformed",
            Self::EventConversion => "committed event conversion failed",
            Self::TaskFailed => "turn cutoff task failed",
            Self::Store(_) => "store operation failed",
        }
    }
}

impl fmt::Display for TurnCutoffError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for TurnCutoffError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(error) => Some(error),
            Self::Conflict
            | Self::UnsupportedProvider
            | Self::MalformedStoredSettings
            | Self::EventConversion
            | Self::TaskFailed => None,
        }
    }
}

fn map_store_error(error: StoreError) -> TurnCutoffError {
    match error {
        StoreError::Conflict => TurnCutoffError::Conflict,
        other => TurnCutoffError::Store(other),
    }
}

/// Public Hub seam that records, resolves, and dismisses durable turn
/// cut-offs and publishes their committed events.
#[derive(Clone)]
pub struct TurnCutoffService {
    store: Store,
    publisher: EventPublisher,
    keychain: Option<Arc<dyn Keychain + Send + Sync>>,
    command_lock: Arc<tokio::sync::Mutex<()>>,
}

impl TurnCutoffService {
    /// Construct a service with a real store, event publisher, and optional
    /// keychain seam for pre-request key checks.
    pub fn new(
        store: Store,
        publisher: EventPublisher,
        keychain: Option<Arc<dyn Keychain + Send + Sync>>,
    ) -> Self {
        Self {
            store,
            publisher,
            keychain,
            command_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Share the Hub command commit/publish lock so cut-off events stay
    /// gap-free and ordered with other committed command events.
    pub fn with_command_lock(mut self, command_lock: Arc<tokio::sync::Mutex<()>>) -> Self {
        self.command_lock = command_lock;
        self
    }

    /// Classify one failed turn and open a durable cut-off when classified.
    ///
    /// `stopReason: aborted` and `stopReason: length` are not cut-offs and
    /// return `Ok(None)` with no write or publish. Duplicate opens return
    /// [`TurnCutoffError::Conflict`] with no write or publish.
    pub async fn record_failed_turn(
        &self,
        input: FailedTurnCutoffInput,
    ) -> Result<Option<TurnCutoffOutcome>, TurnCutoffError> {
        let FailedTurnCutoffInput {
            session_id,
            project_id,
            task_id,
            drone_id,
            card_id,
            stop_reason,
            error_status,
            error_id,
            retryable,
            failed_message_id,
            key_state,
            created_at_ms,
        } = input;
        let fields = CutoffFields {
            stop_reason: &stop_reason,
            error_status,
            error_id,
            retryable,
        };
        let Some(kind) = classify_turn_cutoff(&fields, &key_state) else {
            return Ok(None);
        };
        let open_input = CutoffScope {
            session_id,
            project_id,
            task_id,
            drone_id,
            card_id,
            failed_message_id,
            created_at_ms,
        }
        .into_open_input(kind, stop_reason, error_status, error_id, retryable);
        self.open_cutoff(open_input).await.map(Some)
    }

    /// Derive the sanitized key state for one selected chat provider from the
    /// injected keychain and stored provider verification status.
    pub async fn provider_key_state(
        &self,
        provider: Provider,
    ) -> Result<ProviderKeyState, TurnCutoffError> {
        if provider_key_account(provider).is_none() {
            return Err(TurnCutoffError::UnsupportedProvider);
        }
        let presence = match &self.keychain {
            Some(keychain) => keychain_presence(Arc::clone(keychain), None).await,
            None => KeychainPresence::unavailable(),
        };
        let store = self.store.clone();
        let settings =
            tokio::task::spawn_blocking(move || store.snapshot().map(|snapshot| snapshot.settings))
                .await
                .map_err(|_| TurnCutoffError::TaskFailed)?
                .map_err(map_store_error)?;
        let statuses = project_provider_status(settings.get("provider_status"), presence)
            .map_err(|()| TurnCutoffError::MalformedStoredSettings)?;
        let status = statuses
            .into_iter()
            .find(|status| status.provider == provider)
            .ok_or(TurnCutoffError::UnsupportedProvider)?;
        let mut key_state = ProviderKeyState::from(&status);
        key_state.keychain_unavailable = presence.unavailable;
        Ok(key_state)
    }

    /// Check the selected chat provider's key state before any provider
    /// request. A missing key or unavailable keychain opens an `auth_missing`
    /// cutoff; a stored verification rejection opens an `auth_rejected`
    /// cutoff. A usable key returns `Ok(None)` and writes nothing.
    ///
    /// A pre-request cut-off never reached a provider adapter, so it records
    /// [`PRE_REQUEST_STOP_REASON`] as the intentional empty-string sentinel
    /// required by the non-null contract and schema `stop_reason`.
    pub async fn check_pre_request(
        &self,
        input: PreRequestCutoffInput,
    ) -> Result<Option<TurnCutoffOutcome>, TurnCutoffError> {
        let PreRequestCutoffInput {
            session_id,
            project_id,
            task_id,
            drone_id,
            card_id,
            failed_message_id,
            provider,
            created_at_ms,
        } = input;
        let key_state = self.provider_key_state(provider).await?;
        let Some(kind) = classify_pre_request_key_state(&key_state) else {
            return Ok(None);
        };
        let open_input = CutoffScope {
            session_id,
            project_id,
            task_id,
            drone_id,
            card_id,
            failed_message_id,
            created_at_ms,
        }
        .into_open_input(kind, PRE_REQUEST_STOP_REASON.to_string(), None, None, None);
        self.open_cutoff(open_input).await.map(Some)
    }

    /// Resolve one open cut-off, clearing Session pause and publishing the
    /// committed `turn_cutoff_resolved` event.
    pub async fn resolve_cutoff(
        &self,
        cutoff_id: &str,
        resolved_at_ms: i64,
    ) -> Result<TurnCutoffOutcome, TurnCutoffError> {
        let cutoff_id = cutoff_id.to_string();
        let store = self.store.clone();
        self.commit_transition(move || store.resolve_turn_cutoff(&cutoff_id, resolved_at_ms))
            .await
    }

    /// Dismiss one open cut-off without retrying, clearing Session pause and
    /// publishing the committed `turn_cutoff_dismissed` event.
    pub async fn dismiss_cutoff(
        &self,
        cutoff_id: &str,
        resolved_at_ms: i64,
    ) -> Result<TurnCutoffOutcome, TurnCutoffError> {
        let cutoff_id = cutoff_id.to_string();
        let store = self.store.clone();
        self.commit_transition(move || store.dismiss_turn_cutoff(&cutoff_id, resolved_at_ms))
            .await
    }

    async fn open_cutoff(
        &self,
        input: OpenTurnCutoffInput,
    ) -> Result<TurnCutoffOutcome, TurnCutoffError> {
        let _guard = self.command_lock.lock().await;
        let store = self.store.clone();
        let outcome = tokio::task::spawn_blocking(move || store.open_turn_cutoff(input))
            .await
            .map_err(|_| TurnCutoffError::TaskFailed)?
            .map_err(map_store_error)?;
        self.publish_committed_events(&outcome.committed_events)?;
        Ok(outcome)
    }

    async fn commit_transition(
        &self,
        operation: impl FnOnce() -> Result<TurnCutoffOutcome, StoreError> + Send + 'static,
    ) -> Result<TurnCutoffOutcome, TurnCutoffError> {
        let _guard = self.command_lock.lock().await;
        let outcome = tokio::task::spawn_blocking(operation)
            .await
            .map_err(|_| TurnCutoffError::TaskFailed)?
            .map_err(map_store_error)?;
        self.publish_committed_events(&outcome.committed_events)?;
        Ok(outcome)
    }

    fn publish_committed_events(
        &self,
        committed_events: &[StoredEvent],
    ) -> Result<(), TurnCutoffError> {
        let mut events = Vec::with_capacity(committed_events.len());
        for stored_event in committed_events {
            events.push(
                event_from_stored(stored_event.clone())
                    .map_err(|()| TurnCutoffError::EventConversion)?,
            );
        }
        for event in events {
            self.publisher.publish(event);
        }
        Ok(())
    }
}
