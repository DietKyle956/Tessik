//! Hub usage ingestion seam (ADR 0005, TES-87).
//!
//! A Session hands each normalized [`UsageFact`] to a [`HubUsageRecorder`],
//! which delegates to [`UsageIngestionService`]. The service attributes the
//! fact to the resolved Session model and role carried by the
//! [`UsageAttribution`] the caller supplies - adapter-reported provider or
//! model hints never override it - records the idempotent ledger row
//! together with its compact `usage_recorded` event through
//! [`Store::record_usage`], and publishes only the events this call
//! committed (commit-then-emit). Duplicate `(session_id, message_id)`
//! observations commit nothing and publish nothing.
//!
//! Ordering caveat: the commit/publish lock is per [`UsageIngestionService`]
//! instance, so it serializes only the usage facts recorded through that one
//! instance; a Hub that needs total ordering of usage events should share a
//! single service instance or preserve ordering externally. Strict global
//! ordering with command events is deferred until a Session runtime exists to
//! share the Hub command lock.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tessik_agent::normalize::UsageFact;
use tessik_agent::{SessionClock, SessionClockError, SystemClock, UsageRecorder};
use tessik_contract::{ModelRole, Provider};
use tessik_core::RecordUsageInput;
use tessik_store::{Store, StoreError, StoredEvent, UsageRecordOutcome};

use crate::publisher::EventPublisher;
use crate::server::event_from_stored;

/// Resolved Session attribution for one usage ledger row.
///
/// Attribution comes from the resolved Session model and role, never from
/// adapter-reported hints: [`UsageIngestionService::record_fact`] ignores
/// [`UsageFact::provider`] and [`UsageFact::model_id`]. Scope fields are
/// recorded when the caller has them and stay `None` otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageAttribution {
    /// Model role the usage is attributed to.
    pub role: ModelRole,
    /// Provider that served the request.
    pub provider: Provider,
    /// Model id that served the request.
    pub model_id: String,
    /// Project scope recorded when the caller has it.
    pub project_id: Option<String>,
    /// Task scope recorded when the caller has it.
    pub task_id: Option<String>,
    /// Drone scope recorded when the caller has it.
    pub drone_id: Option<String>,
}

impl UsageAttribution {
    /// Construct an unscoped attribution for one resolved Session model and
    /// role.
    pub fn new(role: ModelRole, provider: Provider, model_id: impl Into<String>) -> Self {
        Self {
            role,
            provider,
            model_id: model_id.into(),
            project_id: None,
            task_id: None,
            drone_id: None,
        }
    }
}

/// Typed failure from the Hub usage ingestion seam.
#[derive(Debug)]
pub enum UsageIngestError {
    /// The injected clock could not produce a row timestamp. Nothing was
    /// written or published.
    Clock(SessionClockError),
    /// A committed event could not be converted to its wire shape. The row
    /// and event are already committed; only publication failed.
    EventConversion,
    /// The store refused the write. Nothing was committed or published.
    Store(StoreError),
}

impl UsageIngestError {
    /// Human-readable, payload-free message for this failure.
    pub const fn message(&self) -> &'static str {
        match self {
            Self::Clock(_) => "usage clock failed",
            Self::EventConversion => "committed event conversion failed",
            Self::Store(_) => "store operation failed",
        }
    }
}

impl fmt::Display for UsageIngestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for UsageIngestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Clock(error) => Some(error),
            Self::Store(error) => Some(error),
            Self::EventConversion => None,
        }
    }
}

/// Public Hub seam that ingests OMP usage facts into the usage ledger and
/// publishes their committed events.
///
/// [`UsageIngestionService::record_fact`] is synchronous: the store blocks
/// on its dedicated writer thread, so callers on any thread can record
/// usage without an async bridge.
///
/// The commit/publish lock is per instance: each service serializes its own
/// `record_fact` calls. A Hub that needs total ordering of usage events should
/// share one service instance or preserve ordering externally.
#[derive(Clone)]
pub struct UsageIngestionService {
    store: Store,
    publisher: EventPublisher,
    commit_lock: Arc<Mutex<()>>,
    clock: Arc<dyn SessionClock>,
}

impl UsageIngestionService {
    /// Construct a service with a real store, event publisher, and the
    /// system clock.
    pub fn new(store: Store, publisher: EventPublisher) -> Self {
        Self {
            store,
            publisher,
            commit_lock: Arc::new(Mutex::new(())),
            clock: Arc::new(SystemClock),
        }
    }

    /// Inject the time seam used for ledger row timestamps.
    pub fn with_clock(mut self, clock: Arc<dyn SessionClock>) -> Self {
        self.clock = clock;
        self
    }

    /// Record one normalized usage fact as an idempotent OMP ledger row.
    ///
    /// The fact's Session and message ids identify the row; role, provider,
    /// and model attribution come from the resolved [`UsageAttribution`],
    /// never from the fact. Under the commit/publish lock the service
    /// commits the row with its `usage_recorded` event through the store
    /// and publishes only the events this call committed. A duplicate
    /// `(session_id, message_id)` observation returns the existing row with
    /// `committed == false` and publishes nothing. Store errors propagate
    /// unchanged so the Session can leave the key unrecorded and retry on
    /// replay.
    pub fn record_fact(
        &self,
        fact: UsageFact,
        attribution: &UsageAttribution,
    ) -> Result<UsageRecordOutcome, UsageIngestError> {
        let _guard = lock_commit(&self.commit_lock);
        let created_at_ms = self.clock.now_unix_ms().map_err(UsageIngestError::Clock)?;
        let input = RecordUsageInput {
            session_id: Some(fact.session_id.clone()),
            message_id: Some(fact.message_id.clone()),
            project_id: attribution.project_id.clone(),
            task_id: attribution.task_id.clone(),
            drone_id: attribution.drone_id.clone(),
            role: attribution.role,
            purpose: None,
            provider: attribution.provider,
            model_id: attribution.model_id.clone(),
            usage: fact.usage.clone(),
            created_at_ms,
        };
        let outcome = self
            .store
            .record_usage(input)
            .map_err(UsageIngestError::Store)?;
        if !outcome.committed_events.is_empty() {
            publish_committed(&self.publisher, &outcome.committed_events)?;
        }
        Ok(outcome)
    }
}

fn lock_commit(lock: &Mutex<()>) -> MutexGuard<'_, ()> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn publish_committed(
    publisher: &EventPublisher,
    committed_events: &[StoredEvent],
) -> Result<(), UsageIngestError> {
    let mut events = Vec::with_capacity(committed_events.len());
    for stored_event in committed_events {
        events.push(
            event_from_stored(stored_event.clone())
                .map_err(|()| UsageIngestError::EventConversion)?,
        );
    }
    for event in events {
        publisher.publish(event);
    }
    Ok(())
}

/// [`UsageRecorder`] implementation for Session wiring: records each
/// normalized usage fact through a [`UsageIngestionService`] with the
/// resolved Session attribution it holds. Session wiring replaces that
/// attribution with [`HubUsageRecorder::set_attribution`] whenever the
/// Session's resolved model or role changes at an idle boundary (ADR 0005).
pub struct HubUsageRecorder {
    service: UsageIngestionService,
    attribution: UsageAttribution,
}

impl HubUsageRecorder {
    /// Construct a recorder bound to one ingestion service and one resolved
    /// Session attribution.
    pub fn new(service: UsageIngestionService, attribution: UsageAttribution) -> Self {
        Self {
            service,
            attribution,
        }
    }

    /// Replace the attribution applied to subsequently recorded facts.
    ///
    /// A Session's resolved model and role can change at an idle boundary:
    /// ADR 0005 applies a changed role assignment to a running Session
    /// without interrupting an active turn, either in place through RPC
    /// `set_model`/`set_thinking_level` or by disposing and respawning the
    /// child for a provider switch. Session wiring must call this whenever
    /// the resolved Session model or role changes so every later fact
    /// attributes to the new assignment. Rows and events committed before
    /// the change keep their recorded attribution, and replaying an earlier
    /// message end stays idempotent under the original row.
    pub fn set_attribution(&mut self, attribution: UsageAttribution) {
        self.attribution = attribution;
    }
}

impl UsageRecorder for HubUsageRecorder {
    fn record_usage(
        &mut self,
        usage: UsageFact,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.service
            .record_fact(usage, &self.attribution)
            .map(|_outcome| ())
            .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)
    }
}
