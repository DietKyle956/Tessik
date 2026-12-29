//! Integration tests for the Hub Special Circumstances provider-conflict
//! recovery Card seam (ADR 0005, TES-85).
//!
//! The pure core decision owns the conflict refusal; these tests exercise the
//! Hub seam that turns a refused review dispatch into a committed, published
//! host Card with the key-config-gated fix action. The review never started,
//! so every assertion also proves the absence of cut-off, Session, Drone, and
//! role-override mutations.

use std::sync::Arc;

use tempfile::TempDir;
use tessik_contract::{
    CardAuthor, CardEffect, CardEffectOpenProviderSettings, CardEffectUseOtherProvider, CardStatus,
    EVENT_CARD_CREATED, ModelRole, Provider,
};
use tessik_core::keychain::{Keychain, KeychainError};
use tessik_core::{MemoryKeychain, Secret};
use tessik_hub::cutoffs::{ProviderConflictCardRequest, TurnCutoffService};
use tessik_hub::publisher::EventPublisher;
use tessik_store::{EventsQuery, Store};

const CREATED_AT_MS: i64 = 1_700_000_000_000;

fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

fn test_home() -> (TempDir, Store) {
    let directory = TempDir::new().expect("tempdir");
    let home = directory.path().join("home");
    std::fs::create_dir_all(&home).expect("home dir");
    let store = Store::open(&home.join("hub.db")).expect("open store");
    (directory, store)
}

struct UnavailableKeychain;

impl Keychain for UnavailableKeychain {
    fn store(&self, _account: &str, _secret: &Secret) -> Result<(), KeychainError> {
        Err(KeychainError::Unavailable)
    }

    fn load(&self, _account: &str) -> Result<Secret, KeychainError> {
        Err(KeychainError::Unavailable)
    }

    fn delete(&self, _account: &str) -> Result<(), KeychainError> {
        Err(KeychainError::Unavailable)
    }
}

fn request(
    special_circumstances_provider: Provider,
    reviewed_drone_provider: Provider,
) -> ProviderConflictCardRequest {
    ProviderConflictCardRequest {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        special_circumstances_provider,
        reviewed_drone_provider,
        created_at_ms: CREATED_AT_MS,
    }
}

fn event_types(store: &Store) -> Vec<String> {
    store
        .events(&EventsQuery {
            limit: 100,
            ..EventsQuery::default()
        })
        .expect("events")
        .into_iter()
        .map(|event| event.event_type)
        .collect()
}

fn assert_no_publish(receiver: &mut tokio::sync::broadcast::Receiver<tessik_contract::Event>) {
    assert!(matches!(
        receiver.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
}

fn assert_review_never_started(store: &Store) {
    assert!(
        store
            .list_open_turn_cutoffs()
            .expect("open cutoffs")
            .is_empty(),
        "provider conflict must not open a cut-off"
    );
    let snapshot = store.snapshot().expect("snapshot");
    assert!(
        !snapshot.settings.contains_key("model_roles"),
        "provider conflict must not write a role override"
    );
    assert!(
        snapshot.sessions.is_empty(),
        "provider conflict must not create a Session"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conflict_with_configured_other_provider_emits_use_other_provider_card() {
    let (_directory, store) = test_home();
    let keychain = Arc::new(MemoryKeychain::new());
    keychain
        .store("zai", &Secret::new("sk-test-zai-key"))
        .expect("seed zai key");
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(
        store.clone(),
        publisher.clone(),
        Some(Arc::clone(&keychain) as Arc<dyn Keychain + Send + Sync>),
    );

    let outcome = service
        .emit_provider_conflict_card(request(Provider::Deepseek, Provider::Deepseek))
        .await
        .expect("conflict emits a Card")
        .expect("conflicting providers produce a Card outcome");

    // Exactly one committed card_created event, published after commit.
    let event = subscriber.try_recv().expect("published card_created event");
    assert_eq!(event.event_type, EVENT_CARD_CREATED);
    assert_eq!(
        event.refs.card_id.as_deref(),
        Some(outcome.card.id.as_str())
    );
    assert_no_publish(&mut subscriber);

    // The stored Card is host-authored, scoped, references no Session, and
    // offers exactly one default action re-pinning the review role with a
    // null-cutoff use_other_provider effect onto the other chat provider.
    let card = store
        .card_by_id(&outcome.card.id)
        .expect("card lookup")
        .expect("card row");
    assert_eq!(card.author, CardAuthor::Host);
    assert_eq!(card.project_id.as_deref(), Some(entity(101).as_str()));
    assert_eq!(card.task_id.as_deref(), Some(entity(102).as_str()));
    assert_eq!(card.drone_id.as_deref(), Some(entity(103).as_str()));
    assert_eq!(card.session_id, None);
    assert_eq!(card.status, CardStatus::Open);
    assert_eq!(card.created_at_ms, CREATED_AT_MS);
    assert_eq!(card.updated_at_ms, CREATED_AT_MS);
    assert_eq!(card.actions.len(), 1);
    assert_eq!(card.actions[0].default, Some(true));
    assert_eq!(
        card.actions[0].effect,
        Some(CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
            target_role: ModelRole::SpecialCircumstances,
            provider: Provider::Zai,
            cutoff_id: None,
        }))
    );

    assert_eq!(event_types(&store), vec![EVENT_CARD_CREATED.to_string()]);
    assert_review_never_started(&store);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conflict_without_other_provider_key_opens_provider_settings() {
    // The other chat provider (z.AI for a DeepSeek review) has no key, so the
    // Card must route the Citizen to Settings instead of offering the switch.
    let (_directory, store) = test_home();
    let keychain: Arc<dyn Keychain + Send + Sync> = Arc::new(MemoryKeychain::new());
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(store.clone(), publisher.clone(), Some(keychain));

    let outcome = service
        .emit_provider_conflict_card(request(Provider::Deepseek, Provider::Deepseek))
        .await
        .expect("conflict emits a Card")
        .expect("conflicting providers produce a Card outcome");

    assert_eq!(
        subscriber
            .try_recv()
            .expect("published card_created event")
            .event_type,
        EVENT_CARD_CREATED
    );
    assert_no_publish(&mut subscriber);

    let card = store
        .card_by_id(&outcome.card.id)
        .expect("card lookup")
        .expect("card row");
    assert_eq!(card.actions.len(), 1);
    assert_eq!(card.actions[0].default, Some(true));
    assert_eq!(
        card.actions[0].effect,
        Some(CardEffect::OpenProviderSettings(
            CardEffectOpenProviderSettings {
                provider: Provider::Zai,
            }
        ))
    );

    assert_eq!(event_types(&store), vec![EVENT_CARD_CREATED.to_string()]);
    assert_review_never_started(&store);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conflict_without_keychain_opens_provider_settings() {
    // With no keychain seam at all the key state is unknown, which must fail
    // closed into the Settings branch rather than offering the switch.
    let (_directory, store) = test_home();
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(store.clone(), publisher.clone(), None);

    let outcome = service
        .emit_provider_conflict_card(request(Provider::Zai, Provider::Zai))
        .await
        .expect("conflict emits a Card")
        .expect("conflicting providers produce a Card outcome");

    assert_eq!(
        subscriber
            .try_recv()
            .expect("published card_created event")
            .event_type,
        EVENT_CARD_CREATED
    );
    assert_no_publish(&mut subscriber);

    let card = store
        .card_by_id(&outcome.card.id)
        .expect("card lookup")
        .expect("card row");
    assert_eq!(
        card.actions[0].effect,
        Some(CardEffect::OpenProviderSettings(
            CardEffectOpenProviderSettings {
                provider: Provider::Deepseek,
            }
        ))
    );

    assert_eq!(event_types(&store), vec![EVENT_CARD_CREATED.to_string()]);
    assert_review_never_started(&store);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conflict_with_unavailable_keychain_opens_provider_settings() {
    let (_directory, store) = test_home();
    let keychain: Arc<dyn Keychain + Send + Sync> = Arc::new(UnavailableKeychain);
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(store.clone(), publisher.clone(), Some(keychain));

    let outcome = service
        .emit_provider_conflict_card(request(Provider::Deepseek, Provider::Deepseek))
        .await
        .expect("conflict emits a Card")
        .expect("conflicting providers produce a Card outcome");

    assert_eq!(
        subscriber
            .try_recv()
            .expect("published card_created event")
            .event_type,
        EVENT_CARD_CREATED
    );
    assert_no_publish(&mut subscriber);

    let card = store
        .card_by_id(&outcome.card.id)
        .expect("card lookup")
        .expect("card row");
    assert_eq!(
        card.actions[0].effect,
        Some(CardEffect::OpenProviderSettings(
            CardEffectOpenProviderSettings {
                provider: Provider::Zai,
            }
        ))
    );

    assert_eq!(event_types(&store), vec![EVENT_CARD_CREATED.to_string()]);
    assert_review_never_started(&store);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_jev_conflict_falls_back_to_own_provider_settings() {
    // local_jev has no other chat provider, so the Card opens Settings for
    // the conflicting provider itself.
    let (_directory, store) = test_home();
    let keychain: Arc<dyn Keychain + Send + Sync> = Arc::new(MemoryKeychain::new());
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(store.clone(), publisher.clone(), Some(keychain));

    let outcome = service
        .emit_provider_conflict_card(request(Provider::LocalJev, Provider::LocalJev))
        .await
        .expect("conflict emits a Card")
        .expect("conflicting providers produce a Card outcome");

    assert_eq!(
        subscriber
            .try_recv()
            .expect("published card_created event")
            .event_type,
        EVENT_CARD_CREATED
    );
    assert_no_publish(&mut subscriber);

    let card = store
        .card_by_id(&outcome.card.id)
        .expect("card lookup")
        .expect("card row");
    assert_eq!(
        card.actions[0].effect,
        Some(CardEffect::OpenProviderSettings(
            CardEffectOpenProviderSettings {
                provider: Provider::LocalJev,
            }
        ))
    );

    assert_eq!(event_types(&store), vec![EVENT_CARD_CREATED.to_string()]);
    assert_review_never_started(&store);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn different_providers_emit_no_card_and_write_nothing() {
    let (_directory, store) = test_home();
    let keychain: Arc<dyn Keychain + Send + Sync> = Arc::new(MemoryKeychain::new());
    let publisher = EventPublisher::new(16);
    let mut subscriber = publisher.subscribe();
    let service = TurnCutoffService::new(store.clone(), publisher.clone(), Some(keychain));

    let outcome = service
        .emit_provider_conflict_card(request(Provider::Deepseek, Provider::Zai))
        .await
        .expect("differing providers pass");
    assert!(outcome.is_none(), "no conflict means no Card");

    assert_no_publish(&mut subscriber);
    assert!(
        store.snapshot().expect("snapshot").cards.is_empty(),
        "no conflict means no stored Card"
    );
    assert!(event_types(&store).is_empty());
    assert_review_never_started(&store);
}
