//! Integration tests for Hub usage ingestion (ADR 0005, TES-87 Wave 2A).
//!
//! These tests exercise the public `UsageIngestionService` /
//! `HubUsageRecorder` seam: duplicate message-end idempotency, resolved
//! Session attribution, NULL versus measured-zero preservation,
//! commit-then-emit publication, and the OMP-only row shape.

use std::sync::Arc;

use serde_json::json;
use tempfile::TempDir;
use tessik_agent::normalize::UsageFact;
use tessik_agent::{SessionClock, SessionClockError, UsageRecorder};
use tessik_contract::{EVENT_USAGE_RECORDED, ModelRole, Provider, SessionUsage};
use tessik_hub::publisher::EventPublisher;
use tessik_hub::usage::{
    HubUsageRecorder, UsageAttribution, UsageIngestError, UsageIngestionService,
};
use tessik_store::{EventsQuery, Store, StoreError, StoredEvent};

const CREATED_AT_MS: i64 = 1_700_000_000_000;
const CREATED_AT_RFC3339: &str = "2023-11-14T22:13:20.000Z";

fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

/// Fixed clock so recorded rows carry a deterministic timestamp.
struct FixedClock(i64);

impl SessionClock for FixedClock {
    fn now_unix_ms(&self) -> Result<i64, SessionClockError> {
        Ok(self.0)
    }
}

fn measured_zero_usage() -> SessionUsage {
    serde_json::from_value(json!({
        "inputTokens": 100,
        "outputTokens": 25,
        "cacheReadTokens": 0,
        "cacheWriteTokens": 0,
        "totalTokens": 125,
    }))
    .expect("usage literal must decode")
}

fn full_usage() -> SessionUsage {
    serde_json::from_value(json!({
        "inputTokens": 1200,
        "outputTokens": 340,
        "cacheReadTokens": 100,
        "cacheWriteTokens": 50,
        "totalTokens": 1690,
        "reasoningTokens": 80,
        "contextTokens": 2048,
        "costInputUsd": 0.0012,
        "costOutputUsd": 0.0034,
        "costCacheReadUsd": 0.0001,
        "costCacheWriteUsd": 0.0002,
        "costTotalUsd": 0.0049,
    }))
    .expect("usage literal must decode")
}

fn fact(session_id: &str, message_id: &str, usage: SessionUsage) -> UsageFact {
    UsageFact {
        session_id: session_id.to_string(),
        message_id: message_id.to_string(),
        provider: None,
        model_id: None,
        usage,
    }
}

fn attribution() -> UsageAttribution {
    let mut attribution =
        UsageAttribution::new(ModelRole::Drone, Provider::Deepseek, "deepseek-v4-flash");
    attribution.project_id = Some(entity(3));
    attribution.task_id = Some(entity(4));
    attribution.drone_id = Some(entity(5));
    attribution
}

struct Fixture {
    _dir: TempDir,
    store: Store,
    publisher: EventPublisher,
    service: UsageIngestionService,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = Store::open(&dir.path().join("hub.db")).expect("open store");
    let publisher = EventPublisher::new(16);
    let service = UsageIngestionService::new(store.clone(), publisher.clone())
        .with_clock(Arc::new(FixedClock(CREATED_AT_MS)));
    Fixture {
        _dir: dir,
        store,
        publisher,
        service,
    }
}

fn usage_events(store: &Store, session_id: &str) -> Vec<StoredEvent> {
    store
        .events(&EventsQuery {
            limit: 100,
            session_id: Some(session_id.to_string()),
            ..EventsQuery::default()
        })
        .expect("events")
        .into_iter()
        .filter(|event| event.event_type == EVENT_USAGE_RECORDED)
        .collect()
}

fn assert_no_publish(receiver: &mut tokio::sync::broadcast::Receiver<tessik_contract::Event>) {
    assert!(matches!(
        receiver.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
}

#[test]
fn duplicate_message_end_commits_one_row_one_event_one_publish() {
    let fixture = fixture();
    let mut subscriber = fixture.publisher.subscribe();
    let session = entity(1);
    let message = entity(2);

    let outcome = fixture
        .service
        .record_fact(
            fact(&session, &message, measured_zero_usage()),
            &attribution(),
        )
        .expect("record usage");
    assert!(outcome.committed);
    assert_eq!(outcome.committed_events.len(), 1);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_USAGE_RECORDED);
    assert_eq!(outcome.usage.session_id.as_deref(), Some(session.as_str()));
    assert_eq!(outcome.usage.message_id.as_deref(), Some(message.as_str()));
    assert_eq!(outcome.usage.purpose, None);
    assert_eq!(outcome.usage.created_at_ms, CREATED_AT_MS);

    // The committed event is published exactly once as the wire shape of
    // the stored event.
    let published = subscriber.try_recv().expect("published event");
    assert_eq!(published.event_type, EVENT_USAGE_RECORDED);
    assert_eq!(u64::from(published.seq), outcome.committed_events[0].seq);
    assert_eq!(published.created_at, CREATED_AT_RFC3339);
    assert_eq!(published.refs.session_id.as_deref(), Some(session.as_str()));
    assert_eq!(
        published.payload.fields.get("usageId"),
        Some(&json!(outcome.usage.id))
    );

    // A duplicate message-end observation for the same message id with
    // different reported usage commits nothing and publishes nothing; the
    // original row is returned unchanged.
    let replay = fixture
        .service
        .record_fact(fact(&session, &message, full_usage()), &attribution())
        .expect("replay usage");
    assert!(!replay.committed);
    assert!(replay.committed_events.is_empty());
    assert_eq!(replay.usage.id, outcome.usage.id);
    assert_eq!(replay.usage.input_tokens, outcome.usage.input_tokens);
    assert_eq!(replay.usage.output_tokens, outcome.usage.output_tokens);
    assert_eq!(replay.usage.total_tokens, outcome.usage.total_tokens);
    assert_eq!(replay.usage.reasoning_tokens, None);
    assert_eq!(replay.usage.cost_total_usd, None);

    assert_eq!(usage_events(&fixture.store, &session).len(), 1);
    assert_no_publish(&mut subscriber);
}

#[test]
fn resolved_attribution_overrides_adapter_provider_and_model() {
    let fixture = fixture();
    let mut subscriber = fixture.publisher.subscribe();
    let session = entity(1);
    let message = entity(2);

    // The resolved Session attribution comes from the caller; the adapter
    // fact may carry its own provider/model hints which must be ignored.
    let mut resolved =
        UsageAttribution::new(ModelRole::SpecialCircumstances, Provider::Zai, "glm-5.1");
    resolved.project_id = Some(entity(3));
    let mut adapter_fact = fact(&session, &message, measured_zero_usage());
    adapter_fact.provider = Some(Provider::Deepseek);
    adapter_fact.model_id = Some("omp-internal-report".to_string());

    let outcome = fixture
        .service
        .record_fact(adapter_fact, &resolved)
        .expect("record usage");
    assert!(outcome.committed);
    assert_eq!(outcome.usage.role, ModelRole::SpecialCircumstances);
    assert_eq!(outcome.usage.provider, Provider::Zai);
    assert_eq!(outcome.usage.model_id, "glm-5.1");
    assert_eq!(
        outcome.usage.project_id.as_deref(),
        Some(entity(3).as_str())
    );
    assert_eq!(outcome.usage.task_id, None);
    assert_eq!(outcome.usage.drone_id, None);
    assert_eq!(outcome.usage.session_id.as_deref(), Some(session.as_str()));
    assert_eq!(outcome.usage.message_id.as_deref(), Some(message.as_str()));

    let published = subscriber.try_recv().expect("published event");
    assert_eq!(
        published.payload.fields.get("role"),
        Some(&json!("special_circumstances"))
    );
    assert_eq!(
        published.payload.fields.get("provider"),
        Some(&json!("zai"))
    );
    assert_eq!(
        published.payload.fields.get("modelId"),
        Some(&json!("glm-5.1"))
    );
    assert_eq!(
        published.payload.fields.get("messageId"),
        Some(&json!(message))
    );
    assert_eq!(
        published.refs.project_id.as_deref(),
        Some(entity(3).as_str())
    );
    assert_eq!(published.refs.session_id.as_deref(), Some(session.as_str()));
}

#[test]
fn absent_values_stay_null_and_measured_zeros_stay_zero() {
    let fixture = fixture();
    let mut subscriber = fixture.publisher.subscribe();
    let session = entity(1);
    let message = entity(2);

    // Cache tokens and total cost are measured zeros; input cost, other
    // costs, reasoning, and context are absent.
    let usage = serde_json::from_value(json!({
        "inputTokens": 100,
        "outputTokens": 25,
        "cacheReadTokens": 0,
        "cacheWriteTokens": 0,
        "totalTokens": 125,
        "costTotalUsd": 0.0,
    }))
    .expect("usage literal must decode");
    let outcome = fixture
        .service
        .record_fact(fact(&session, &message, usage), &attribution())
        .expect("record usage");
    let row = &outcome.usage;
    assert_eq!(row.cache_read_tokens, 0);
    assert_eq!(row.cache_write_tokens, 0);
    assert_eq!(row.cost_total_usd, Some(0.0));
    assert_eq!(row.cost_input_usd, None);
    assert_eq!(row.cost_output_usd, None);
    assert_eq!(row.cost_cache_read_usd, None);
    assert_eq!(row.cost_cache_write_usd, None);
    assert_eq!(row.reasoning_tokens, None);
    assert_eq!(row.context_tokens, None);

    let published = subscriber.try_recv().expect("published event");
    assert_eq!(
        published.payload.fields.get("cacheReadTokens"),
        Some(&json!(0))
    );
    assert_eq!(
        published.payload.fields.get("costTotalUsd"),
        Some(&json!(0.0))
    );
    assert!(!published.payload.fields.contains_key("costInputUsd"));
    assert!(!published.payload.fields.contains_key("reasoningTokens"));
    assert!(!published.payload.fields.contains_key("contextTokens"));

    // A later message reporting full usage keeps present values present and
    // never backfills the absent ones.
    let second = fixture
        .service
        .record_fact(fact(&session, &entity(30), full_usage()), &attribution())
        .expect("record second usage");
    let second_row = &second.usage;
    assert_eq!(second_row.reasoning_tokens, Some(80));
    assert_eq!(second_row.context_tokens, Some(2048));
    assert_eq!(second_row.cost_total_usd, Some(0.0049));

    let published_second = subscriber.try_recv().expect("second published event");
    assert_eq!(
        published_second.payload.fields.get("reasoningTokens"),
        Some(&json!(80))
    );
    assert_eq!(
        published_second.payload.fields.get("contextTokens"),
        Some(&json!(2048))
    );
    assert_eq!(
        published_second.payload.fields.get("costTotalUsd"),
        Some(&json!(0.0049))
    );
}

#[test]
fn store_refusal_writes_and_publishes_nothing_and_replay_can_retry() {
    let fixture = fixture();
    let mut subscriber = fixture.publisher.subscribe();
    let session = entity(1);
    let message = entity(2);

    // A chat role attributed to a non-chat provider is refused by store
    // validation: no row, no event, no publish, and a payload-free error.
    let bad = UsageAttribution::new(ModelRole::Mind, Provider::LocalJev, "jev-1.14");
    let error = fixture
        .service
        .record_fact(fact(&session, &message, measured_zero_usage()), &bad)
        .expect_err("refused input");
    assert!(matches!(
        error,
        UsageIngestError::Store(StoreError::InvalidInput(_))
    ));
    assert_eq!(error.to_string(), "store operation failed");
    assert!(usage_events(&fixture.store, &session).is_empty());
    assert_no_publish(&mut subscriber);

    // The refused fact leaves nothing recorded, so a corrected retry
    // commits normally.
    let outcome = fixture
        .service
        .record_fact(
            fact(&session, &message, measured_zero_usage()),
            &attribution(),
        )
        .expect("retry usage");
    assert!(outcome.committed);
    assert_eq!(usage_events(&fixture.store, &session).len(), 1);
    assert_eq!(
        subscriber.try_recv().expect("published event").event_type,
        EVENT_USAGE_RECORDED
    );
}

#[test]
fn hub_usage_recorder_emits_omp_rows_only() {
    let fixture = fixture();
    let session = entity(1);
    let message = entity(2);
    let probe = fixture.service.clone();
    let mut recorder = HubUsageRecorder::new(fixture.service, attribution());

    let first = fact(&session, &message, measured_zero_usage());
    UsageRecorder::record_usage(&mut recorder, first.clone()).expect("record via recorder");
    // Replay of the same message-end is idempotent through the recorder.
    UsageRecorder::record_usage(&mut recorder, first).expect("replay via recorder");

    assert_eq!(usage_events(&fixture.store, &session).len(), 1);

    // Read the row back through the store seam: every V1 row from the
    // recorder is an OMP row with Session and message ids and no Sub-Mind
    // purpose.
    let outcome = probe
        .record_fact(fact(&session, &message, full_usage()), &attribution())
        .expect("probe row");
    assert!(!outcome.committed);
    assert_eq!(outcome.usage.purpose, None);
    assert_eq!(outcome.usage.session_id.as_deref(), Some(session.as_str()));
    assert_eq!(outcome.usage.message_id.as_deref(), Some(message.as_str()));
    assert_ne!(outcome.usage.role, ModelRole::SubMind);

    // A recorder whose attribution the store refuses boxes a payload-free
    // error and writes nothing.
    let mut bad_recorder = HubUsageRecorder::new(
        UsageIngestionService::new(fixture.store.clone(), fixture.publisher.clone())
            .with_clock(Arc::new(FixedClock(CREATED_AT_MS))),
        UsageAttribution::new(ModelRole::Mind, Provider::LocalJev, "jev-1.14"),
    );
    let error = UsageRecorder::record_usage(
        &mut bad_recorder,
        fact(&entity(11), &entity(12), measured_zero_usage()),
    )
    .expect_err("refused input");
    assert_eq!(error.to_string(), "store operation failed");
    assert!(usage_events(&fixture.store, &entity(11)).is_empty());
}

#[test]
fn hub_usage_recorder_set_attribution_reattributes_subsequent_facts() {
    let fixture = fixture();
    let mut subscriber = fixture.publisher.subscribe();
    let session = entity(1);
    let first_message = entity(2);
    let second_message = entity(3);
    let probe = fixture.service.clone();
    let mut recorder = HubUsageRecorder::new(
        fixture.service,
        UsageAttribution::new(ModelRole::Mind, Provider::Deepseek, "model-a"),
    );

    // Facts recorded before any update attribute to the construction-time
    // resolved Session model and role.
    UsageRecorder::record_usage(
        &mut recorder,
        fact(&session, &first_message, measured_zero_usage()),
    )
    .expect("record first fact");
    let first_published = subscriber.try_recv().expect("first published event");
    assert_eq!(
        first_published.payload.fields.get("role"),
        Some(&json!("mind"))
    );
    assert_eq!(
        first_published.payload.fields.get("provider"),
        Some(&json!("deepseek"))
    );
    assert_eq!(
        first_published.payload.fields.get("modelId"),
        Some(&json!("model-a"))
    );

    // The Session's resolved model and role change at an idle boundary
    // (ADR 0005); Session wiring updates the recorder attribution, and a
    // later message records under the new attribution.
    let switched = UsageAttribution::new(ModelRole::Drone, Provider::Zai, "model-b");
    recorder.set_attribution(switched.clone());
    UsageRecorder::record_usage(
        &mut recorder,
        fact(&session, &second_message, measured_zero_usage()),
    )
    .expect("record second fact");
    let second_published = subscriber.try_recv().expect("second published event");
    assert_eq!(
        second_published.payload.fields.get("role"),
        Some(&json!("drone"))
    );
    assert_eq!(
        second_published.payload.fields.get("provider"),
        Some(&json!("zai"))
    );
    assert_eq!(
        second_published.payload.fields.get("modelId"),
        Some(&json!("model-b"))
    );

    // Replaying the first message-end after the switch stays idempotent
    // against the original row: nothing new commits, publishes nothing,
    // and the stored row keeps its recorded attribution even when probed
    // under the switched attribution.
    UsageRecorder::record_usage(&mut recorder, fact(&session, &first_message, full_usage()))
        .expect("replay first fact");
    let replay = probe
        .record_fact(fact(&session, &first_message, full_usage()), &switched)
        .expect("probe replayed row");
    assert!(!replay.committed);
    assert!(replay.committed_events.is_empty());
    assert_eq!(
        first_published.payload.fields.get("usageId"),
        Some(&json!(replay.usage.id))
    );
    assert_eq!(replay.usage.role, ModelRole::Mind);
    assert_eq!(replay.usage.provider, Provider::Deepseek);
    assert_eq!(replay.usage.model_id, "model-a");

    // Exactly the two real facts committed one OMP row each; no stray
    // publication remains.
    assert_eq!(usage_events(&fixture.store, &session).len(), 2);
    assert_no_publish(&mut subscriber);
}
