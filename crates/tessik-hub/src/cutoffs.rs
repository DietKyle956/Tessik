//! Hub turn cut-off wiring seam (ADR 0005, TES-80, TES-81, TES-82).
//!
//! The future Session runtime calls [`TurnCutoffService`] when a turn fails,
//! when a retrying or healing turn completes cleanly, or before any provider
//! request is attempted. Classification, automatic retry policy, and
//! recovery Card wording stay pure in `tessik-core`; this module commits the
//! durable `turn_cutoffs` row, any host-authored recovery Card and its
//! `card_created` event, and the Activity-visible cut-off event atomically
//! through `tessik-store`, then publishes the committed events through the
//! Hub [`EventPublisher`] while holding the shared command lock so live
//! delivery remains ordered. Post-commit RPC work (retrying the retained turn
//! or compacting context) runs only through the injected [`TurnRetryControl`],
//! whose calls are command acknowledgments: turn outcomes arrive later through
//! [`TurnCutoffService::record_retry_succeeded`] or a subsequent
//! [`TurnCutoffService::record_failed_turn`]. Error prose is never accepted
//! here.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tessik_contract::{
    CardAuthoring, CardStatus, CutoffKind, ModelRole, Provider, ProviderVerification,
};
use tessik_core::keychain::Keychain;
use tessik_core::{
    CardAuthorScope, CardIds, CardRevisionChange, CutoffFields, ProviderConflictCardError,
    ProviderConflictCardInput, ProviderKeyState, RecoveryCardInput, RecoveryPath, RetryPlan,
    RetryState, classify_pre_request_key_state, classify_turn_cutoff, new_card_ids,
    new_card_revision_id, new_turn_cutoff_id, other_chat_provider, parse_model_role_overrides,
    plan_retry, provider_conflict_card_authoring, provider_key_account, recovery_card_authoring,
    recovery_path, resolve_session_target, reviewer_provider_conflict,
};
use tessik_store::{
    AuthRejectionCardChange, AuthRejectionInput, CardOutcome, OpenTurnCutoff, OpenTurnCutoffInput,
    ProviderKeyRecoveryInput, Store, StoreError, StoredEvent, TurnCutoffOutcome,
};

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
    fn wait_until_ms(&self, at_ms: i64) -> Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
}

fn system_now_ms() -> i64 {
    let nanos = time::OffsetDateTime::now_utc().unix_timestamp_nanos();
    i64::try_from(nanos / 1_000_000).unwrap_or(i64::MAX)
}

struct SystemTurnRetryClock;

impl TurnRetryClock for SystemTurnRetryClock {
    fn now_ms(&self) -> i64 {
        system_now_ms()
    }

    fn wait_until_ms(&self, at_ms: i64) -> Pin<Box<dyn Future<Output = ()> + Send + 'static>> {
        Box::pin(async move {
            loop {
                let now = system_now_ms();
                if now >= at_ms {
                    break;
                }
                let wait_ms = u64::try_from(at_ms.saturating_sub(now)).unwrap_or(u64::MAX);
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
            }
        })
    }
}

/// Typed command failure from post-commit retry or compact control work.
///
/// Control methods only acknowledge that a command was handed to the Session
/// runtime; they never carry a turn outcome. Turn failures arrive later as
/// typed [`FailedTurnCutoffInput`] values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnRetryControlError {
    /// No retry or compact control is available for this Session runtime.
    Unavailable,
    /// The Session runtime could not accept the retry or compact command.
    CommandFailed,
}

impl TurnRetryControlError {
    /// Human-readable, payload-free message for this control failure.
    pub const fn message(&self) -> &'static str {
        match self {
            Self::Unavailable => "turn retry control is unavailable",
            Self::CommandFailed => "turn retry command failed",
        }
    }
}

impl fmt::Display for TurnRetryControlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for TurnRetryControlError {}

/// Post-commit RPC control seam for retrying a retained turn or running one
/// OMP compact on a paused Session.
///
/// Both methods are command-triggering operations that return only a command
/// acknowledgment or typed command error. They never report turn success or
/// failure.
pub trait TurnRetryControl: Send + Sync {
    /// Ask the Session runtime to re-prompt the retained failed turn once
    /// without duplicating its user message.
    fn retry_last_turn(&self, session_id: &str) -> Result<(), TurnRetryControlError>;

    /// Ask the Session runtime to run one OMP `compact` for the Session.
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
/// Provider error prose is deliberately absent from this type. `role` and
/// `provider` are the typed model role and selected provider of the failed
/// call; `ModelRole::SubMind` never opens a cut-off, pauses a Session, or
/// retries. The service emits its own recovery Card and records that
/// generated id on the cut-off row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedTurnCutoffInput {
    pub role: ModelRole,
    pub provider: Provider,
    pub session_id: String,
    pub project_id: Option<String>,
    pub task_id: Option<String>,
    pub drone_id: Option<String>,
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
/// keychain seam and stored sanitized `provider_status` setting; `role` is
/// the typed model role whose key is being checked and becomes the recovery
/// Card effect target when the provider offers a switch. A pre-request
/// cut-off never reached a provider request or adapter, so no raw adapter
/// `stopReason` exists; the stored `stop_reason` uses the intentional
/// [`PRE_REQUEST_STOP_REASON`] empty-string sentinel because the contract and
/// schema require a non-null string. The service emits its own recovery Card
/// and records that generated id on the cut-off row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreRequestCutoffInput {
    pub role: ModelRole,
    pub session_id: String,
    pub project_id: Option<String>,
    pub task_id: Option<String>,
    pub drone_id: Option<String>,
    pub failed_message_id: Option<String>,
    pub provider: Provider,
    pub created_at_ms: i64,
}

/// Input facts for emitting the Special Circumstances provider-conflict Card.
///
/// The caller reports the provider the Special Circumstances review resolved
/// to and the reviewed Drone's recorded active provider. The pure core
/// decision refuses equal providers; this service then commits and publishes
/// the host Card offering the one-step fix. The review never started, so the
/// Card references no Session and no cut-off exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConflictCardRequest {
    pub project_id: Option<String>,
    pub task_id: Option<String>,
    pub drone_id: Option<String>,
    pub special_circumstances_provider: Provider,
    pub reviewed_drone_provider: Provider,
    pub created_at_ms: i64,
}

/// Session, target, and attribution fields shared by both cut-off inputs
/// when opening a durable cut-off.
struct CutoffScope {
    session_id: String,
    project_id: Option<String>,
    task_id: Option<String>,
    drone_id: Option<String>,
    failed_message_id: Option<String>,
    created_at_ms: i64,
    role: ModelRole,
    provider: Provider,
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
            card_id: None,
            role: Some(self.role),
            provider: Some(self.provider),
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
    /// A post-commit retry command was refused or unavailable.
    RetryControl(TurnRetryControlError),
    /// The store refused the operation.
    Store(StoreError),
    /// The Special Circumstances provider has no other chat provider, so no
    /// answerable provider-conflict Card exists. Nothing was written or
    /// published.
    ProviderConflictCard(ProviderConflictCardError),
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
            Self::RetryControl(_) => "turn retry control failed",
            Self::Store(_) => "store operation failed",
            Self::ProviderConflictCard(_) => "provider-conflict recovery requires a chat provider",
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
            Self::RetryControl(error) => Some(error),
            Self::ProviderConflictCard(error) => Some(error),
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

/// Prepared auth cut-off recovery for one provider key verification result.
///
/// The plan holds the store recovery mutations to commit atomically with the
/// provider key status command and the resolved Session list used for
/// post-commit retry control calls. Planning performs only reads and keychain
/// presence checks; it writes nothing and publishes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderKeyRecoveryPlan {
    recovery: ProviderKeyRecoveryInput,
    resolved_cutoffs: Vec<ProviderKeyResolvedCutoff>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProviderKeyResolvedCutoff {
    cutoff_id: String,
    session_id: String,
}

impl ProviderKeyRecoveryPlan {
    fn none() -> Self {
        Self {
            recovery: ProviderKeyRecoveryInput::None,
            resolved_cutoffs: Vec::new(),
        }
    }

    /// Store recovery input for the atomic provider key status commit.
    pub fn store_recovery_input(&self) -> ProviderKeyRecoveryInput {
        self.recovery.clone()
    }
}

/// In-memory retry phase for an open cut-off whose automatic recovery work is
/// active (not persisted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetryPhase {
    /// The single delayed `network_transient` retry is scheduled.
    ScheduledTransient,
    /// The residual `context_overflow` compact-then-retry is in progress.
    Compacting,
    /// The retry command was acknowledged and the turn outcome is pending.
    RetryInFlight,
}

struct SessionAttempt {
    cutoff_id: String,
    retry_state: RetryState,
    phase: RetryPhase,
}

struct RetryRuntime {
    sessions: Arc<Mutex<HashMap<String, SessionAttempt>>>,
    recoveries: Arc<Mutex<HashMap<String, TurnCutoffRecovery>>>,
    tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
}

impl RetryRuntime {
    fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            recoveries: Arc::new(Mutex::new(HashMap::new())),
            tasks: Mutex::new(HashMap::new()),
        }
    }
}

impl Drop for RetryRuntime {
    fn drop(&mut self) {
        if let Ok(mut tasks) = self.tasks.lock() {
            for (_, handle) in tasks.drain() {
                handle.abort();
            }
        }
    }
}

fn store_attempt(
    sessions: &Mutex<HashMap<String, SessionAttempt>>,
    session_id: &str,
    cutoff_id: &str,
    retry_state: RetryState,
    phase: RetryPhase,
) -> Result<(), TurnCutoffError> {
    let mut sessions = sessions.lock().map_err(|_| TurnCutoffError::TaskFailed)?;
    sessions.insert(
        session_id.to_string(),
        SessionAttempt {
            cutoff_id: cutoff_id.to_string(),
            retry_state,
            phase,
        },
    );
    Ok(())
}

fn existing_retry_state(
    sessions: &Mutex<HashMap<String, SessionAttempt>>,
    session_id: &str,
) -> RetryState {
    sessions
        .lock()
        .ok()
        .and_then(|sessions| sessions.get(session_id).map(|attempt| attempt.retry_state))
        .unwrap_or(RetryState {
            automatic_retry_used: false,
            overflow_compact_used: false,
        })
}

fn active_attempt_cutoff(
    sessions: &Mutex<HashMap<String, SessionAttempt>>,
    session_id: &str,
) -> Option<String> {
    sessions.lock().ok().and_then(|sessions| {
        sessions.get(session_id).and_then(|attempt| {
            matches!(
                attempt.phase,
                RetryPhase::ScheduledTransient | RetryPhase::Compacting | RetryPhase::RetryInFlight
            )
            .then(|| attempt.cutoff_id.clone())
        })
    })
}

fn begin_scheduled_retry(
    sessions: &Mutex<HashMap<String, SessionAttempt>>,
    session_id: &str,
    cutoff_id: &str,
) -> bool {
    let Ok(mut sessions) = sessions.lock() else {
        return false;
    };
    let Some(attempt) = sessions.get_mut(session_id) else {
        return false;
    };
    if attempt.cutoff_id != cutoff_id || attempt.phase != RetryPhase::ScheduledTransient {
        return false;
    }
    attempt.phase = RetryPhase::RetryInFlight;
    true
}

fn set_attempt_phase(
    sessions: &Mutex<HashMap<String, SessionAttempt>>,
    cutoff_id: &str,
    phase: RetryPhase,
) {
    if let Ok(mut sessions) = sessions.lock() {
        for attempt in sessions.values_mut() {
            if attempt.cutoff_id == cutoff_id {
                attempt.phase = phase;
                break;
            }
        }
    }
}

fn remove_attempt_for_cutoff(sessions: &Mutex<HashMap<String, SessionAttempt>>, cutoff_id: &str) {
    if let Ok(mut sessions) = sessions.lock() {
        sessions.retain(|_, attempt| attempt.cutoff_id != cutoff_id);
    }
}

fn stop_attempt_for_command_error(
    sessions: &Mutex<HashMap<String, SessionAttempt>>,
    cutoff_id: &str,
) -> bool {
    let Ok(mut sessions) = sessions.lock() else {
        return false;
    };
    let before = sessions.len();
    sessions.retain(|_, attempt| attempt.cutoff_id != cutoff_id);
    sessions.len() != before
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

fn cancel_scheduled_task(
    tasks: &Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    cutoff_id: &str,
) {
    if let Ok(mut tasks) = tasks.lock()
        && let Some(handle) = tasks.remove(cutoff_id)
    {
        handle.abort();
    }
}

/// Recovery action selected by the pure core plan for a chat-role failure
/// that will open a durable cut-off. `RetryPlan::SubMindNoRetry` is handled
/// before cutoff creation and has no action here.
enum RetryAction {
    ScheduleTransientRetry { retry_at_ms: i64 },
    CompactThenRetry,
    StopForRecovery { kind: CutoffKind },
}

impl RetryAction {
    fn from_plan(plan: RetryPlan) -> Option<Self> {
        match plan {
            RetryPlan::ScheduleTransientRetry { retry_at_ms } => {
                Some(Self::ScheduleTransientRetry { retry_at_ms })
            }
            RetryPlan::CompactThenRetry => Some(Self::CompactThenRetry),
            RetryPlan::StopForRecovery { kind } => Some(Self::StopForRecovery { kind }),
            RetryPlan::SubMindNoRetry => None,
        }
    }
}

trait CommittedEventOutcome {
    fn committed_events(&self) -> &[StoredEvent];
}

impl CommittedEventOutcome for TurnCutoffOutcome {
    fn committed_events(&self) -> &[StoredEvent] {
        &self.committed_events
    }
}

impl CommittedEventOutcome for CardOutcome {
    fn committed_events(&self) -> &[StoredEvent] {
        &self.committed_events
    }
}

async fn commit_and_publish<T: CommittedEventOutcome + Send + 'static>(
    publisher: &EventPublisher,
    command_lock: &tokio::sync::Mutex<()>,
    operation: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, TurnCutoffError> {
    let _guard = command_lock.lock().await;
    let outcome = tokio::task::spawn_blocking(operation)
        .await
        .map_err(|_| TurnCutoffError::TaskFailed)?
        .map_err(map_store_error)?;
    publish_committed_events(publisher, outcome.committed_events())?;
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

/// Recovery Card emission context carried across scheduled retry and
/// context-overflow recovery paths.
#[derive(Clone)]
struct RecoveryCardContext {
    cutoff_id: String,
    kind: CutoffKind,
    provider: Provider,
    role: ModelRole,
    created_at_ms: i64,
}

/// Minimal commit/publish context for emitting recovery Cards without holding
/// the service's retry runtime, so dropping the service still aborts
/// scheduled tasks.
#[derive(Clone)]
struct RecoveryCardEmitter {
    store: Store,
    publisher: EventPublisher,
    keychain: Option<Arc<dyn Keychain + Send + Sync>>,
    command_lock: Arc<tokio::sync::Mutex<()>>,
}

/// Session and target facts used to author one recovery Card.
struct RecoveryCardScope<'a> {
    session_id: &'a str,
    project_id: Option<&'a str>,
    task_id: Option<&'a str>,
    drone_id: Option<&'a str>,
}

impl RecoveryCardEmitter {
    fn from_service(service: &TurnCutoffService) -> Self {
        Self {
            store: service.store.clone(),
            publisher: service.publisher.clone(),
            keychain: service.keychain.clone(),
            command_lock: Arc::clone(&service.command_lock),
        }
    }

    async fn other_provider_configured(&self, provider: Provider) -> bool {
        let Some(other) = other_chat_provider(provider) else {
            return false;
        };
        let Some(keychain) = &self.keychain else {
            return false;
        };
        keychain_presence(Arc::clone(keychain), None)
            .await
            .configured(other)
    }

    async fn build_recovery_card(
        &self,
        context: &RecoveryCardContext,
        scope: RecoveryCardScope<'_>,
    ) -> CardAuthoring {
        let other_provider_configured = self.other_provider_configured(context.provider).await;
        recovery_card_authoring(&RecoveryCardInput {
            kind: context.kind,
            cutoff_id: &context.cutoff_id,
            session_id: scope.session_id,
            project_id: scope.project_id,
            task_id: scope.task_id,
            drone_id: scope.drone_id,
            provider: context.provider,
            target_role: context.role,
            other_provider_configured,
        })
    }

    async fn recovery_card_emission(
        &self,
        context: &RecoveryCardContext,
        scope: RecoveryCardScope<'_>,
    ) -> (CardIds, CardAuthoring) {
        let ids = new_card_ids();
        let authoring = self.build_recovery_card(context, scope).await;
        (ids, authoring)
    }

    async fn commit_recovery_card(
        &self,
        ids: CardIds,
        authoring: CardAuthoring,
        operation: impl FnOnce(Store, CardIds, CardAuthoring) -> Result<TurnCutoffOutcome, StoreError>
        + Send
        + 'static,
    ) -> Result<TurnCutoffOutcome, TurnCutoffError> {
        let store = self.store.clone();
        let publisher = self.publisher.clone();
        let command_lock = Arc::clone(&self.command_lock);
        commit_and_publish(&publisher, &command_lock, move || {
            operation(store, ids, authoring)
        })
        .await
    }

    async fn open_cutoff_with_card(
        &self,
        context: &RecoveryCardContext,
        mut open_input: OpenTurnCutoffInput,
    ) -> Result<TurnCutoffOutcome, TurnCutoffError> {
        let scope = RecoveryCardScope {
            session_id: &open_input.session_id,
            project_id: open_input.project_id.as_deref(),
            task_id: open_input.task_id.as_deref(),
            drone_id: open_input.drone_id.as_deref(),
        };
        let (ids, authoring) = self.recovery_card_emission(context, scope).await;
        let cutoff_id = context.cutoff_id.clone();
        open_input.card_id = Some(ids.card_id.clone());
        self.commit_recovery_card(ids, authoring, move |store, ids, authoring| {
            store.open_turn_cutoff_with_card(
                &cutoff_id,
                open_input,
                &CardAuthorScope::Host,
                &authoring,
                ids,
            )
        })
        .await
    }

    async fn attach_to_open_cutoff(
        &self,
        context: &RecoveryCardContext,
    ) -> Result<Option<TurnCutoffOutcome>, TurnCutoffError> {
        let store = self.store.clone();
        let cutoff_id = context.cutoff_id.clone();
        let cutoff_for_read = cutoff_id.clone();
        let existing = tokio::task::spawn_blocking(move || store.get_turn_cutoff(&cutoff_for_read))
            .await
            .map_err(|_| TurnCutoffError::TaskFailed)?
            .map_err(map_store_error)?;
        let Some(cutoff) = existing else {
            return Ok(None);
        };
        let scope = RecoveryCardScope {
            session_id: &cutoff.session_id,
            project_id: cutoff.project_id.as_deref(),
            task_id: cutoff.task_id.as_deref(),
            drone_id: cutoff.drone_id.as_deref(),
        };
        let (ids, authoring) = self.recovery_card_emission(context, scope).await;
        let created_at_ms = context.created_at_ms;
        let outcome = self
            .commit_recovery_card(ids, authoring, move |store, ids, authoring| {
                store.attach_card_to_turn_cutoff(
                    &cutoff_id,
                    &CardAuthorScope::Host,
                    &authoring,
                    ids,
                    created_at_ms,
                )
            })
            .await?;
        Ok(Some(outcome))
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
    /// return `Ok(None)` with no write or publish. A failed `ModelRole::SubMind`
    /// call likewise returns `Ok(None)` with no write, pause, retry schedule,
    /// or control call. When the Session already has an open cut-off whose
    /// automatic retry or compact recovery is active, a new failed turn is
    /// treated as that retry failing: the existing cut-off stays open, its
    /// recovery is recorded from the new final typed kind, the matching
    /// recovery Card is attached and published, and no second cut-off,
    /// schedule, or control call is produced. Otherwise a duplicate open on
    /// the same Session returns [`TurnCutoffError::Conflict`] with no write,
    /// orphan Card, or publish.
    pub async fn record_failed_turn(
        &self,
        input: FailedTurnCutoffInput,
    ) -> Result<Option<TurnCutoffOutcome>, TurnCutoffError> {
        let FailedTurnCutoffInput {
            role,
            provider,
            session_id,
            project_id,
            task_id,
            drone_id,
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
        let existing_state = existing_retry_state(&self.retry.sessions, &session_id);
        let plan = plan_retry(kind, role, existing_state, self.retry_clock.now_ms());
        let Some(action) = RetryAction::from_plan(plan) else {
            return Ok(None);
        };
        if let Some(cutoff_id) = active_attempt_cutoff(&self.retry.sessions, &session_id) {
            cancel_scheduled_task(&self.retry.tasks, &cutoff_id);
            remove_attempt_for_cutoff(&self.retry.sessions, &cutoff_id);
            store_recovery(&self.retry.recoveries, &cutoff_id, kind);
            let emitter = RecoveryCardEmitter::from_service(self);
            let recovery = RecoveryCardContext {
                cutoff_id,
                kind,
                provider,
                role,
                created_at_ms,
            };
            return emitter.attach_to_open_cutoff(&recovery).await;
        }
        let open_input = CutoffScope {
            session_id,
            project_id,
            task_id,
            drone_id,
            failed_message_id,
            created_at_ms,
            role,
            provider,
        }
        .into_open_input(kind, stop_reason, error_status, error_id, retryable);
        let mut opened = if matches!(action, RetryAction::StopForRecovery { .. }) {
            let emitter = RecoveryCardEmitter::from_service(self);
            let recovery = RecoveryCardContext {
                cutoff_id: new_turn_cutoff_id(),
                kind,
                provider,
                role,
                created_at_ms,
            };
            emitter.open_cutoff_with_card(&recovery, open_input).await?
        } else {
            let store = self.store.clone();
            let publisher = self.publisher.clone();
            let command_lock = Arc::clone(&self.command_lock);
            commit_and_publish(&publisher, &command_lock, move || {
                store.open_turn_cutoff(open_input)
            })
            .await?
        };
        let recovery = RecoveryCardContext {
            cutoff_id: opened.cutoff.id.clone(),
            kind: opened.cutoff.kind,
            provider,
            role,
            created_at_ms,
        };
        if let Some(attached) = self
            .apply_retry_action(&opened, action, existing_state, recovery)
            .await?
        {
            opened.cutoff = attached.cutoff;
            opened.committed_events.extend(attached.committed_events);
        }
        Ok(Some(opened))
    }

    /// Resolve the Session's open cut-off when a retrying or healing turn
    /// completes cleanly.
    ///
    /// Resolves the cut-off with the injected clock's current time, publishes
    /// the committed `turn_cutoff_resolved` event, and clears the in-memory
    /// retry state. Returns `Ok(None)` when the Session has no open cut-off in
    /// an automatic retry or recovery state.
    pub async fn record_retry_succeeded(
        &self,
        session_id: &str,
    ) -> Result<Option<TurnCutoffOutcome>, TurnCutoffError> {
        let Some(cutoff_id) = active_attempt_cutoff(&self.retry.sessions, session_id) else {
            return Ok(None);
        };
        cancel_scheduled_task(&self.retry.tasks, &cutoff_id);
        remove_attempt_for_cutoff(&self.retry.sessions, &cutoff_id);
        let resolved_at_ms = self.retry_clock.now_ms();
        let store = self.store.clone();
        let cutoff_id_for_commit = cutoff_id;
        let outcome = commit_and_publish(&self.publisher, &self.command_lock, move || {
            store.resolve_turn_cutoff(&cutoff_id_for_commit, resolved_at_ms)
        })
        .await?;
        Ok(Some(outcome))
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
            role,
            session_id,
            project_id,
            task_id,
            drone_id,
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
            failed_message_id,
            created_at_ms,
            role,
            provider,
        }
        .into_open_input(kind, PRE_REQUEST_STOP_REASON.to_string(), None, None, None);
        let emitter = RecoveryCardEmitter::from_service(self);
        let recovery = RecoveryCardContext {
            cutoff_id: new_turn_cutoff_id(),
            kind,
            provider,
            role,
            created_at_ms,
        };
        let outcome = emitter.open_cutoff_with_card(&recovery, open_input).await?;
        Ok(Some(outcome))
    }

    /// Emit the Special Circumstances provider-conflict recovery Card.
    ///
    /// The pure core decision ([`reviewer_provider_conflict`]) refuses a
    /// review whose Special Circumstances provider equals the reviewed
    /// Drone's provider; differing providers pass with `Ok(None)` and no
    /// store, keychain, or event work at all. On conflict this service
    /// derives whether the other chat provider's key is configured from the
    /// injected keychain seam exactly like the recovery Cards, builds the
    /// host Card authoring through the pure core builder, and commits and
    /// publishes the single `card_created` event under the shared command
    /// lock. A non-chat Special Circumstances provider (local JEV) has no
    /// other chat provider to move the review to, so emission fails closed
    /// with [`TurnCutoffError::ProviderConflictCard`] and writes nothing.
    /// The review never started, so no `turn_cutoffs` row, Session, Drone,
    /// Task, or role-override mutation occurs and the Card carries no
    /// cutoff id.
    pub async fn emit_provider_conflict_card(
        &self,
        request: ProviderConflictCardRequest,
    ) -> Result<Option<CardOutcome>, TurnCutoffError> {
        let ProviderConflictCardRequest {
            project_id,
            task_id,
            drone_id,
            special_circumstances_provider,
            reviewed_drone_provider,
            created_at_ms,
        } = request;
        if reviewer_provider_conflict(special_circumstances_provider, reviewed_drone_provider)
            .is_ok()
        {
            return Ok(None);
        }
        let emitter = RecoveryCardEmitter::from_service(self);
        let other_provider_configured = emitter
            .other_provider_configured(special_circumstances_provider)
            .await;
        let authoring = provider_conflict_card_authoring(&ProviderConflictCardInput {
            project_id: project_id.as_deref(),
            task_id: task_id.as_deref(),
            drone_id: drone_id.as_deref(),
            special_circumstances_provider,
            other_provider_configured,
        })
        .map_err(TurnCutoffError::ProviderConflictCard)?;
        let ids = new_card_ids();
        let store = self.store.clone();
        let outcome = commit_and_publish(&self.publisher, &self.command_lock, move || {
            store.emit_card(&CardAuthorScope::Host, &authoring, ids, created_at_ms)
        })
        .await?;
        Ok(Some(outcome))
    }

    /// Prepare the auth cut-off recovery matching one provider key
    /// verification result (ADR 0005, TES-84) without writing or publishing.
    ///
    /// Matching requires an open `auth_missing` or `auth_rejected` cut-off
    /// whose stored role and provider context are both present, whose stored
    /// provider equals `provider`, and whose role resolves to `provider` under
    /// the current `model_roles` overrides and built-in defaults. Cut-offs
    /// without context, for another provider, or for a role now assigned to a
    /// different provider are skipped untouched. Model role settings are never
    /// modified and no provider switch is performed.
    ///
    /// `Verified` plans cutoff resolutions and the matching Session ids to
    /// retry after commit. `Rejected` plans each `auth_rejected` Card revision
    /// or host replacement Card authoring and never retries. `Unverified`
    /// returns an empty plan.
    pub async fn plan_provider_key_recovery(
        &self,
        provider: Provider,
        verification: ProviderVerification,
        now_ms: i64,
    ) -> Result<ProviderKeyRecoveryPlan, TurnCutoffError> {
        match verification {
            ProviderVerification::Unverified => Ok(ProviderKeyRecoveryPlan::none()),
            ProviderVerification::Verified => {
                let cutoffs = self.matching_open_auth_cutoffs(provider).await?;
                if cutoffs.is_empty() {
                    return Ok(ProviderKeyRecoveryPlan::none());
                }
                let resolved_cutoffs: Vec<ProviderKeyResolvedCutoff> = cutoffs
                    .into_iter()
                    .map(|open| ProviderKeyResolvedCutoff {
                        cutoff_id: open.cutoff.id,
                        session_id: open.cutoff.session_id,
                    })
                    .collect();
                let cutoff_ids = resolved_cutoffs
                    .iter()
                    .map(|resolved| resolved.cutoff_id.clone())
                    .collect();
                Ok(ProviderKeyRecoveryPlan {
                    recovery: ProviderKeyRecoveryInput::ResolveCutoffs {
                        resolved_at_ms: now_ms,
                        cutoff_ids,
                    },
                    resolved_cutoffs,
                })
            }
            ProviderVerification::Rejected => {
                let cutoffs = self.matching_open_auth_cutoffs(provider).await?;
                if cutoffs.is_empty() {
                    return Ok(ProviderKeyRecoveryPlan::none());
                }
                let mut rejections = Vec::with_capacity(cutoffs.len());
                for open in &cutoffs {
                    rejections.push(self.plan_rejected_cutoff(open, provider, now_ms).await?);
                }
                Ok(ProviderKeyRecoveryPlan {
                    recovery: ProviderKeyRecoveryInput::RejectCutoffs { rejections },
                    resolved_cutoffs: Vec::new(),
                })
            }
        }
    }

    /// Apply post-commit provider key recovery effects that must run only after
    /// the combined store transaction committed freshly.
    ///
    /// For a verified plan, cancels any scheduled retry task, clears in-memory
    /// attempt state for each resolved cut-off, and asks
    /// [`TurnRetryControl::retry_last_turn`] for each resolved Session once.
    /// Every matching Session is attempted; the first refusal is returned as
    /// [`TurnCutoffError::RetryControl`]. Rejected and unverified plans perform
    /// no retry.
    pub fn apply_committed_provider_key_recovery(
        &self,
        plan: ProviderKeyRecoveryPlan,
    ) -> Result<(), TurnCutoffError> {
        let mut first_error = None;
        for resolved in plan.resolved_cutoffs {
            cancel_scheduled_task(&self.retry.tasks, &resolved.cutoff_id);
            remove_attempt_for_cutoff(&self.retry.sessions, &resolved.cutoff_id);
            if let Err(error) = self
                .retry_control
                .retry_last_turn(&resolved.session_id)
                .map_err(TurnCutoffError::RetryControl)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    async fn matching_open_auth_cutoffs(
        &self,
        provider: Provider,
    ) -> Result<Vec<OpenTurnCutoff>, TurnCutoffError> {
        let store = self.store.clone();
        let open = tokio::task::spawn_blocking(move || store.list_open_turn_cutoffs())
            .await
            .map_err(|_| TurnCutoffError::TaskFailed)?
            .map_err(map_store_error)?;
        let candidates: Vec<OpenTurnCutoff> = open
            .into_iter()
            .filter(|open| {
                matches!(
                    open.cutoff.kind,
                    CutoffKind::AuthMissing | CutoffKind::AuthRejected
                ) && open.role.is_some()
                    && open.provider == Some(provider)
            })
            .collect();
        if candidates.is_empty() {
            return Ok(candidates);
        }
        let store = self.store.clone();
        let raw_model_roles = tokio::task::spawn_blocking(move || {
            store
                .snapshot()
                .map(|snapshot| snapshot.settings.get("model_roles").cloned())
        })
        .await
        .map_err(|_| TurnCutoffError::TaskFailed)?
        .map_err(map_store_error)?;
        let overrides = parse_model_role_overrides(raw_model_roles.as_ref())
            .map_err(|_| TurnCutoffError::MalformedStoredSettings)?;
        Ok(candidates
            .into_iter()
            .filter(|open| {
                open.role.is_some_and(|role| {
                    resolve_session_target(role, &overrides)
                        .is_ok_and(|target| target.provider == provider)
                })
            })
            .collect())
    }

    async fn plan_rejected_cutoff(
        &self,
        open: &OpenTurnCutoff,
        provider: Provider,
        now_ms: i64,
    ) -> Result<AuthRejectionInput, TurnCutoffError> {
        let role = open.role.ok_or(TurnCutoffError::Conflict)?;
        let card_id = open
            .cutoff
            .card_id
            .clone()
            .ok_or(TurnCutoffError::Conflict)?;
        let emitter = RecoveryCardEmitter::from_service(self);
        let context = RecoveryCardContext {
            cutoff_id: open.cutoff.id.clone(),
            kind: CutoffKind::AuthRejected,
            provider,
            role,
            created_at_ms: now_ms,
        };
        let scope = RecoveryCardScope {
            session_id: &open.cutoff.session_id,
            project_id: open.cutoff.project_id.as_deref(),
            task_id: open.cutoff.task_id.as_deref(),
            drone_id: open.cutoff.drone_id.as_deref(),
        };
        let authoring = emitter.build_recovery_card(&context, scope).await;
        let store = self.store.clone();
        let card_id_for_read = card_id.clone();
        let card = tokio::task::spawn_blocking(move || store.card_by_id(&card_id_for_read))
            .await
            .map_err(|_| TurnCutoffError::TaskFailed)?
            .map_err(map_store_error)?
            .ok_or(TurnCutoffError::Store(StoreError::NotFound))?;
        let change = if card.status == CardStatus::Open {
            let CardAuthoring {
                title,
                body,
                actions,
                ..
            } = authoring;
            AuthRejectionCardChange::ReviseOpenCard {
                revision_id: new_card_revision_id(),
                change: CardRevisionChange {
                    title: Some(title),
                    body: Some(body),
                    actions: Some(actions),
                    evidence: None,
                },
            }
        } else {
            AuthRejectionCardChange::AuthorReplacementCard {
                authoring,
                ids: new_card_ids(),
            }
        };
        Ok(AuthRejectionInput {
            cutoff_id: open.cutoff.id.clone(),
            created_at_ms: now_ms,
            card: change,
        })
    }

    /// Resolve one open cut-off, clearing Session pause and publishing the
    /// committed `turn_cutoff_resolved` event.
    pub async fn resolve_cutoff(
        &self,
        cutoff_id: &str,
        resolved_at_ms: i64,
    ) -> Result<TurnCutoffOutcome, TurnCutoffError> {
        cancel_scheduled_task(&self.retry.tasks, cutoff_id);
        let cutoff_id = cutoff_id.to_string();
        let store = self.store.clone();
        let outcome = commit_and_publish(&self.publisher, &self.command_lock, move || {
            store.resolve_turn_cutoff(&cutoff_id, resolved_at_ms)
        })
        .await?;
        remove_attempt_for_cutoff(&self.retry.sessions, &outcome.cutoff.id);
        Ok(outcome)
    }

    /// Dismiss one open cut-off without retrying, clearing Session pause and
    /// publishing the committed `turn_cutoff_dismissed` event.
    pub async fn dismiss_cutoff(
        &self,
        cutoff_id: &str,
        resolved_at_ms: i64,
    ) -> Result<TurnCutoffOutcome, TurnCutoffError> {
        cancel_scheduled_task(&self.retry.tasks, cutoff_id);
        let cutoff_id = cutoff_id.to_string();
        let store = self.store.clone();
        let outcome = commit_and_publish(&self.publisher, &self.command_lock, move || {
            store.dismiss_turn_cutoff(&cutoff_id, resolved_at_ms)
        })
        .await?;
        remove_attempt_for_cutoff(&self.retry.sessions, &outcome.cutoff.id);
        Ok(outcome)
    }

    async fn apply_retry_action(
        &self,
        opened: &TurnCutoffOutcome,
        action: RetryAction,
        existing_state: RetryState,
        recovery: RecoveryCardContext,
    ) -> Result<Option<TurnCutoffOutcome>, TurnCutoffError> {
        let cutoff = &opened.cutoff;
        let session_id = cutoff.session_id.clone();
        match action {
            RetryAction::ScheduleTransientRetry { retry_at_ms } => {
                let next_state = RetryState {
                    automatic_retry_used: true,
                    overflow_compact_used: existing_state.overflow_compact_used,
                };
                store_attempt(
                    &self.retry.sessions,
                    &session_id,
                    &recovery.cutoff_id,
                    next_state,
                    RetryPhase::ScheduledTransient,
                )?;
                self.schedule_transient_retry(session_id, retry_at_ms, recovery);
                Ok(None)
            }
            RetryAction::CompactThenRetry => {
                let next_state = RetryState {
                    automatic_retry_used: existing_state.automatic_retry_used,
                    overflow_compact_used: true,
                };
                store_attempt(
                    &self.retry.sessions,
                    &session_id,
                    &recovery.cutoff_id,
                    next_state,
                    RetryPhase::Compacting,
                )?;
                self.run_context_overflow_recovery(&session_id, recovery)
                    .await
            }
            RetryAction::StopForRecovery { kind } => {
                store_recovery(&self.retry.recoveries, &recovery.cutoff_id, kind);
                Ok(None)
            }
        }
    }

    fn schedule_transient_retry(
        &self,
        session_id: String,
        retry_at_ms: i64,
        recovery: RecoveryCardContext,
    ) {
        let clock = Arc::clone(&self.retry_clock);
        let wait = clock.wait_until_ms(retry_at_ms);
        let control = Arc::clone(&self.retry_control);
        let sessions = Arc::clone(&self.retry.sessions);
        let recoveries = Arc::clone(&self.retry.recoveries);
        let emitter = RecoveryCardEmitter::from_service(self);
        let task_cutoff_id = recovery.cutoff_id.clone();
        let task = tokio::spawn(async move {
            wait.await;
            if !begin_scheduled_retry(&sessions, &session_id, &recovery.cutoff_id) {
                return;
            }
            if control.retry_last_turn(&session_id).is_err()
                && stop_attempt_for_command_error(&sessions, &recovery.cutoff_id)
            {
                store_recovery(&recoveries, &recovery.cutoff_id, recovery.kind);
                let _ = emitter.attach_to_open_cutoff(&recovery).await;
            }
        });
        if let Ok(mut tasks) = self.retry.tasks.lock() {
            tasks.insert(task_cutoff_id, task);
        }
    }

    async fn run_context_overflow_recovery(
        &self,
        session_id: &str,
        recovery: RecoveryCardContext,
    ) -> Result<Option<TurnCutoffOutcome>, TurnCutoffError> {
        let emitter = RecoveryCardEmitter::from_service(self);
        if self.retry_control.compact(session_id).is_err() {
            remove_attempt_for_cutoff(&self.retry.sessions, &recovery.cutoff_id);
            store_recovery(&self.retry.recoveries, &recovery.cutoff_id, recovery.kind);
            return emitter.attach_to_open_cutoff(&recovery).await;
        }
        if self.retry_control.retry_last_turn(session_id).is_err() {
            remove_attempt_for_cutoff(&self.retry.sessions, &recovery.cutoff_id);
            store_recovery(&self.retry.recoveries, &recovery.cutoff_id, recovery.kind);
            return emitter.attach_to_open_cutoff(&recovery).await;
        }
        set_attempt_phase(
            &self.retry.sessions,
            &recovery.cutoff_id,
            RetryPhase::RetryInFlight,
        );
        Ok(None)
    }
}
