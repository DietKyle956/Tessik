//! Hub turn cut-off wiring seam (ADR 0005, TES-80, TES-81).
//!
//! The future Session runtime calls [`TurnCutoffService`] when a turn fails
//! or before any provider request is attempted. Classification and automatic
//! retry policy stay pure in `tessik-core`; this module commits the durable
//! `turn_cutoffs` row and its Activity-visible event through `tessik-store`,
//! then publishes the committed events through the Hub [`EventPublisher`]
//! while holding the shared command lock so live delivery remains ordered.
//! Post-commit RPC work (retrying the retained turn or compacting context)
//! runs only through the injected [`TurnRetryControl`] after the open cut-off
//! is committed and published. Error prose is never accepted here.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tessik_contract::{CutoffKind, ModelRole, Provider};
use tessik_core::keychain::Keychain;
use tessik_core::{
    CutoffFields, ProviderKeyState, RecoveryPath, RetryPlan, RetryState,
    classify_pre_request_key_state, classify_turn_cutoff, plan_retry, provider_key_account,
    recovery_path,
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

/// Injected time seam for automatic retry scheduling and resolution
/// timestamps.
pub trait TurnRetryClock: Send + Sync {
    /// Current Unix time in milliseconds.
    fn now_ms(&self) -> i64;

    /// Wait until the clock reaches `at_ms`.
    fn wait_until_ms(&self, at_ms: i64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

struct SystemTurnRetryClock;

impl TurnRetryClock for SystemTurnRetryClock {
    fn now_ms(&self) -> i64 {
        let nanos = time::OffsetDateTime::now_utc().unix_timestamp_nanos();
        i64::try_from(nanos / 1_000_000).unwrap_or(i64::MAX)
    }

    fn wait_until_ms(&self, at_ms: i64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            loop {
                let now = self.now_ms();
                if now >= at_ms {
                    break;
                }
                let wait_ms = u64::try_from(at_ms.saturating_sub(now)).unwrap_or(u64::MAX);
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
            }
        })
    }
}

/// Raw typed fields from one failed post-commit retry or compact call.
///
/// The shape mirrors `SessionTurnFailed` without error prose so the final
/// recovery kind is classified only from typed fields plus key state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRetryFailure {
    pub stop_reason: String,
    pub error_status: Option<u16>,
    pub error_id: Option<u64>,
    pub retryable: Option<bool>,
}

/// Typed failure from post-commit retry or compact control work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnRetryControlError {
    /// The control observed a failed provider call carrying typed fields.
    Failed(TurnRetryFailure),
    /// No retry or compact control is available for this Session runtime.
    Unavailable,
}

/// Post-commit RPC control seam for retrying a retained turn or running one
/// OMP compact on a paused Session.
pub trait TurnRetryControl: Send + Sync {
    /// Re-prompt the retained failed turn once without duplicating its user
    /// message.
    fn retry_last_turn(&self, session_id: &str) -> Result<(), TurnRetryControlError>;

    /// Run one OMP `compact` for the Session.
    fn compact(&self, session_id: &str) -> Result<(), TurnRetryControlError>;
}

struct UnavailableTurnRetryControl;

impl TurnRetryControl for UnavailableTurnRetryControl {
    fn retry_last_turn(&self, _session_id: &str) -> Result<(), TurnRetryControlError> {
        Err(TurnRetryControlError::Unavailable)
    }

    fn compact(&self, _session_id: &str) -> Result<(), TurnRetryControlError> {
        Err(TurnRetryControlError::Unavailable)
    }
}

/// Final typed cut-off kind and selected recovery path held in memory for a
/// stopped cut-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnCutoffRecovery {
    pub kind: CutoffKind,
    pub path: RecoveryPath,
}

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

struct SessionAttempt {
    cutoff_id: String,
    retry_state: RetryState,
}

struct RetryRuntime {
    sessions: Arc<Mutex<HashMap<String, SessionAttempt>>>,
    recoveries: Arc<Mutex<HashMap<String, TurnCutoffRecovery>>>,
    tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    cancelled: Arc<AtomicBool>,
}

impl RetryRuntime {
    fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            recoveries: Arc::new(Mutex::new(HashMap::new())),
            tasks: Mutex::new(HashMap::new()),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    fn cancel_task(&self, cutoff_id: &str) {
        if let Ok(mut tasks) = self.tasks.lock()
            && let Some(handle) = tasks.remove(cutoff_id)
        {
            handle.abort();
        }
    }

    fn remove_session_state(&self, cutoff_id: &str) {
        remove_attempt_for_cutoff(&self.sessions, cutoff_id);
    }
}

impl Drop for RetryRuntime {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Ok(mut tasks) = self.tasks.lock() {
            for (_, handle) in tasks.drain() {
                handle.abort();
            }
        }
    }
}

fn remove_attempt_for_cutoff(sessions: &Mutex<HashMap<String, SessionAttempt>>, cutoff_id: &str) {
    if let Ok(mut sessions) = sessions.lock() {
        sessions.retain(|_, attempt| attempt.cutoff_id != cutoff_id);
    }
}

fn store_recovery(
    recoveries: &Mutex<HashMap<String, TurnCutoffRecovery>>,
    cutoff_id: &str,
    final_kind: CutoffKind,
) {
    let recovery = TurnCutoffRecovery {
        kind: final_kind,
        path: recovery_path(final_kind),
    };
    if let Ok(mut recoveries) = recoveries.lock() {
        recoveries.insert(cutoff_id.to_string(), recovery);
    }
}

fn classify_final_failure(
    error: &TurnRetryControlError,
    key_state: &ProviderKeyState,
    fallback_kind: CutoffKind,
) -> CutoffKind {
    match error {
        TurnRetryControlError::Failed(failure) => {
            let fields = CutoffFields {
                stop_reason: &failure.stop_reason,
                error_status: failure.error_status,
                error_id: failure.error_id,
                retryable: failure.retryable,
            };
            classify_turn_cutoff(&fields, key_state).unwrap_or(fallback_kind)
        }
        TurnRetryControlError::Unavailable => fallback_kind,
    }
}

async fn commit_open(
    publisher: &EventPublisher,
    command_lock: &tokio::sync::Mutex<()>,
    store: Store,
    input: OpenTurnCutoffInput,
) -> Result<TurnCutoffOutcome, TurnCutoffError> {
    let _guard = command_lock.lock().await;
    let outcome = tokio::task::spawn_blocking(move || store.open_turn_cutoff(input))
        .await
        .map_err(|_| TurnCutoffError::TaskFailed)?
        .map_err(map_store_error)?;
    publish_committed_events(publisher, &outcome.committed_events)?;
    Ok(outcome)
}

async fn commit_transition(
    publisher: &EventPublisher,
    command_lock: &tokio::sync::Mutex<()>,
    operation: impl FnOnce() -> Result<TurnCutoffOutcome, StoreError> + Send + 'static,
) -> Result<TurnCutoffOutcome, TurnCutoffError> {
    let _guard = command_lock.lock().await;
    let outcome = tokio::task::spawn_blocking(operation)
        .await
        .map_err(|_| TurnCutoffError::TaskFailed)?
        .map_err(map_store_error)?;
    publish_committed_events(publisher, &outcome.committed_events)?;
    Ok(outcome)
}

fn publish_committed_events(
    publisher: &EventPublisher,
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
        publisher.publish(event);
    }
    Ok(())
}

/// Public Hub seam that records, resolves, and dismisses durable turn
/// cut-offs and publishes their committed events.
#[derive(Clone)]
pub struct TurnCutoffService {
    store: Store,
    publisher: EventPublisher,
    keychain: Option<Arc<dyn Keychain + Send + Sync>>,
    command_lock: Arc<tokio::sync::Mutex<()>>,
    retry_clock: Arc<dyn TurnRetryClock>,
    retry_control: Arc<dyn TurnRetryControl>,
    retry: Arc<RetryRuntime>,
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
            retry_clock: Arc::new(SystemTurnRetryClock),
            retry_control: Arc::new(UnavailableTurnRetryControl),
            retry: Arc::new(RetryRuntime::new()),
        }
    }

    /// Share the Hub command commit/publish lock so cut-off events stay
    /// gap-free and ordered with other committed command events.
    pub fn with_command_lock(mut self, command_lock: Arc<tokio::sync::Mutex<()>>) -> Self {
        self.command_lock = command_lock;
        self
    }

    /// Inject the time seam used for retry scheduling and resolution
    /// timestamps.
    pub fn with_retry_clock(mut self, clock: Arc<dyn TurnRetryClock>) -> Self {
        self.retry_clock = clock;
        self
    }

    /// Inject the post-commit RPC control used for retrying a retained turn
    /// and running one OMP compact.
    pub fn with_retry_control(mut self, control: Arc<dyn TurnRetryControl>) -> Self {
        self.retry_control = control;
        self
    }

    /// In-memory final typed kind and recovery path for a cut-off that
    /// stopped after automatic retry or compact, if one was recorded.
    pub fn recovery_for(&self, cutoff_id: &str) -> Option<TurnCutoffRecovery> {
        self.retry
            .recoveries
            .lock()
            .ok()
            .and_then(|recoveries| recoveries.get(cutoff_id).copied())
    }

    /// Classify one failed turn and open a durable cut-off when classified.
    ///
    /// `stopReason: aborted` and `stopReason: length` are not cut-offs and
    /// return `Ok(None)` with no write or publish. Duplicate opens return
    /// [`TurnCutoffError::Conflict`] with no write or publish. After the open
    /// cut-off and event commit and publish, the pure core retry plan selects
    /// zero or one automatic transient retry, one compact-then-retry for
    /// residual context overflow, or immediate recovery.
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
        let opened = self.open_cutoff(open_input).await?;
        self.plan_after_open(&opened, key_state).await?;
        Ok(Some(opened))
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
        self.retry.cancel_task(cutoff_id);
        let cutoff_id = cutoff_id.to_string();
        let store = self.store.clone();
        let outcome = commit_transition(&self.publisher, &self.command_lock, move || {
            store.resolve_turn_cutoff(&cutoff_id, resolved_at_ms)
        })
        .await?;
        self.retry.remove_session_state(&outcome.cutoff.id);
        Ok(outcome)
    }

    /// Dismiss one open cut-off without retrying, clearing Session pause and
    /// publishing the committed `turn_cutoff_dismissed` event.
    pub async fn dismiss_cutoff(
        &self,
        cutoff_id: &str,
        resolved_at_ms: i64,
    ) -> Result<TurnCutoffOutcome, TurnCutoffError> {
        self.retry.cancel_task(cutoff_id);
        let cutoff_id = cutoff_id.to_string();
        let store = self.store.clone();
        let outcome = commit_transition(&self.publisher, &self.command_lock, move || {
            store.dismiss_turn_cutoff(&cutoff_id, resolved_at_ms)
        })
        .await?;
        self.retry.remove_session_state(&outcome.cutoff.id);
        Ok(outcome)
    }

    async fn plan_after_open(
        &self,
        opened: &TurnCutoffOutcome,
        key_state: ProviderKeyState,
    ) -> Result<(), TurnCutoffError> {
        let cutoff = &opened.cutoff;
        let session_id = cutoff.session_id.clone();
        let cutoff_id = cutoff.id.clone();
        let existing_state = match self.retry.sessions.lock() {
            Ok(sessions) => sessions.get(&session_id).map(|attempt| attempt.retry_state),
            Err(_) => None,
        }
        .unwrap_or(RetryState {
            automatic_retry_used: false,
            overflow_compact_used: false,
        });
        let now_ms = self.retry_clock.now_ms();
        let plan = plan_retry(cutoff.kind, ModelRole::Mind, existing_state, now_ms);
        match plan {
            RetryPlan::ScheduleTransientRetry { retry_at_ms } => {
                let next_state = RetryState {
                    automatic_retry_used: true,
                    overflow_compact_used: existing_state.overflow_compact_used,
                };
                self.store_attempt(&session_id, &cutoff_id, next_state)?;
                self.schedule_transient_retry(session_id, cutoff_id, retry_at_ms, key_state);
            }
            RetryPlan::CompactThenRetry => {
                let next_state = RetryState {
                    automatic_retry_used: existing_state.automatic_retry_used,
                    overflow_compact_used: true,
                };
                self.store_attempt(&session_id, &cutoff_id, next_state)?;
                self.run_context_overflow_recovery(&session_id, &cutoff_id, key_state)
                    .await?;
            }
            RetryPlan::StopForRecovery { kind } => {
                self.store_attempt(&session_id, &cutoff_id, existing_state)?;
                store_recovery(&self.retry.recoveries, &cutoff_id, kind);
            }
            RetryPlan::SubMindNoRetry => {
                self.store_attempt(&session_id, &cutoff_id, existing_state)?;
                store_recovery(&self.retry.recoveries, &cutoff_id, cutoff.kind);
            }
        }
        Ok(())
    }

    fn store_attempt(
        &self,
        session_id: &str,
        cutoff_id: &str,
        retry_state: RetryState,
    ) -> Result<(), TurnCutoffError> {
        let mut sessions = self
            .retry
            .sessions
            .lock()
            .map_err(|_| TurnCutoffError::TaskFailed)?;
        sessions.insert(
            session_id.to_string(),
            SessionAttempt {
                cutoff_id: cutoff_id.to_string(),
                retry_state,
            },
        );
        Ok(())
    }

    fn schedule_transient_retry(
        &self,
        session_id: String,
        cutoff_id: String,
        retry_at_ms: i64,
        key_state: ProviderKeyState,
    ) {
        let store = self.store.clone();
        let publisher = self.publisher.clone();
        let command_lock = Arc::clone(&self.command_lock);
        let clock = Arc::clone(&self.retry_clock);
        let control = Arc::clone(&self.retry_control);
        let sessions = Arc::clone(&self.retry.sessions);
        let recoveries = Arc::clone(&self.retry.recoveries);
        let cancelled = Arc::clone(&self.retry.cancelled);
        let task_cutoff_id = cutoff_id.clone();
        let task = tokio::spawn(async move {
            clock.wait_until_ms(retry_at_ms).await;
            if cancelled.load(Ordering::SeqCst) {
                return;
            }
            let result = control.retry_last_turn(&session_id);
            if cancelled.load(Ordering::SeqCst) {
                return;
            }
            match result {
                Ok(()) => {
                    let resolved_at_ms = clock.now_ms();
                    let cutoff_id_for_commit = cutoff_id.clone();
                    let resolved = commit_transition(&publisher, &command_lock, move || {
                        store.resolve_turn_cutoff(&cutoff_id_for_commit, resolved_at_ms)
                    })
                    .await;
                    if resolved.is_ok() {
                        remove_attempt_for_cutoff(&sessions, &cutoff_id);
                    }
                }
                Err(error) => {
                    let final_kind =
                        classify_final_failure(&error, &key_state, CutoffKind::NetworkTransient);
                    store_recovery(&recoveries, &cutoff_id, final_kind);
                }
            }
        });
        if let Ok(mut tasks) = self.retry.tasks.lock() {
            tasks.insert(task_cutoff_id, task);
        }
    }

    async fn run_context_overflow_recovery(
        &self,
        session_id: &str,
        cutoff_id: &str,
        key_state: ProviderKeyState,
    ) -> Result<(), TurnCutoffError> {
        match self.retry_control.compact(session_id) {
            Ok(()) => {}
            Err(error) => {
                let final_kind =
                    classify_final_failure(&error, &key_state, CutoffKind::ContextOverflow);
                store_recovery(&self.retry.recoveries, cutoff_id, final_kind);
                return Ok(());
            }
        }
        match self.retry_control.retry_last_turn(session_id) {
            Ok(()) => {
                let resolved_at_ms = self.retry_clock.now_ms();
                let cutoff_id_for_commit = cutoff_id.to_string();
                let store = self.store.clone();
                let resolved = commit_transition(&self.publisher, &self.command_lock, move || {
                    store.resolve_turn_cutoff(&cutoff_id_for_commit, resolved_at_ms)
                })
                .await?;
                self.retry.remove_session_state(&resolved.cutoff.id);
                Ok(())
            }
            Err(error) => {
                let final_kind =
                    classify_final_failure(&error, &key_state, CutoffKind::ContextOverflow);
                store_recovery(&self.retry.recoveries, cutoff_id, final_kind);
                Ok(())
            }
        }
    }

    async fn open_cutoff(
        &self,
        input: OpenTurnCutoffInput,
    ) -> Result<TurnCutoffOutcome, TurnCutoffError> {
        commit_open(
            &self.publisher,
            &self.command_lock,
            self.store.clone(),
            input,
        )
        .await
    }
}
