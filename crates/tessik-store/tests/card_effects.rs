use rusqlite::Connection;
use tempfile::tempdir;
use tessik_contract::{
    CardActionAuthoring, CardAuthoring, CardEffect, CardEffectFailure,
    CardEffectOpenProviderSettings, CardEffectRetryTurn, CardEffectSucceeded,
    CardEffectUseOtherProvider, CardResolutionResult, CardStatus, CutoffKind, EVENT_CARD_ANSWERED,
    EVENT_CARD_CREATED, EVENT_CARD_REVISED, EVENT_CARD_WITHDRAWN, EVENT_MODEL_ROLE_CHANGED,
    EVENT_SESSION_RENEWED, EVENT_TURN_CUTOFF_DISMISSED, EVENT_TURN_CUTOFF_OPENED,
    EVENT_TURN_CUTOFF_RESOLVED, EventRefs, ModelRole, Provider, RoleAssignment, SessionKind,
    SessionRenewedReason, ThinkingLevel, TurnCutoffStatus,
};
use tessik_core::{
    CardActionSource, CardAuthorScope, CardEffectExecutionPlan, CardEffectHostFacts, CardIds,
    CardRevisionChange, OpenSessionRecord, PreparedNewSession, RenewSessionRecord,
    repin_role_assignment,
};
use tessik_store::{
    AnswerCardInput, EventsQuery, OpenTurnCutoffInput, Store, StoreError, WithdrawCardInput,
};

const SESSION_CREATED_MS: i64 = 1_700_000_000_000;
const CUTOFF_CREATED_MS: i64 = 1_700_000_001_000;
const ANSWERED_AT_MS: i64 = 1_700_000_002_000;
const ANSWERED_AT_RFC3339: &str = "2023-11-14T22:13:22.000Z";

fn hash(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

fn ids(card: u128, revision: u128) -> CardIds {
    CardIds {
        card_id: entity(card),
        revision_id: entity(revision),
    }
}

fn events_query() -> EventsQuery {
    EventsQuery {
        limit: 100,
        ..EventsQuery::default()
    }
}

fn table_count(db: &std::path::Path, table: &str) -> i64 {
    let conn = Connection::open(db).expect("direct open");
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .expect("count rows")
}

fn open_session(store: &Store, id: &str, session_dir: &str) -> OpenSessionRecord {
    let record = OpenSessionRecord {
        id: id.to_string(),
        kind: SessionKind::Mind,
        drone_id: None,
        session_dir: session_dir.to_string(),
        native_session_file: format!("native-{id}.jsonl"),
        stamp: hash('a'),
        prompt_hash: hash('b'),
        tools_hash: hash('c'),
        cwd: "/work".to_string(),
        created_at_ms: SESSION_CREATED_MS,
    };
    store.open_session(record.clone()).expect("open session");
    record
}

fn cutoff_input(session_id: &str, card_id: &str) -> OpenTurnCutoffInput {
    OpenTurnCutoffInput {
        session_id: session_id.to_string(),
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: None,
        kind: CutoffKind::ContextOverflow,
        stop_reason: "error".to_string(),
        error_status: Some(400),
        error_id: Some(0x0080_0000),
        retryable: Some(false),
        failed_message_id: Some("msg-user-failed".to_string()),
        card_id: Some(card_id.to_string()),
        role: None,
        provider: None,
        created_at_ms: CUTOFF_CREATED_MS,
    }
}

fn action(
    id: &str,
    label: &str,
    default: Option<bool>,
    effect: Option<CardEffect>,
) -> CardActionAuthoring {
    CardActionAuthoring {
        id: id.to_string(),
        label: label.to_string(),
        default,
        danger: None,
        declines: None,
        effect,
    }
}

fn recovery_authoring(session_id: &str, effect: CardEffect) -> CardAuthoring {
    CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: None,
        session_id: Some(session_id.to_string()),
        title: "Recover this conversation".to_string(),
        body: "Choose how to continue.".to_string(),
        actions: vec![
            action("recover", "Recover", Some(true), Some(effect)),
            action("decline", "Decline", Some(false), None),
        ],
        evidence: None,
    }
}

fn answer_input(
    command_id: &str,
    payload_hash: &str,
    card_id: &str,
    action_id: &str,
    host_facts: CardEffectHostFacts,
    created_at_ms: i64,
) -> AnswerCardInput {
    AnswerCardInput {
        command_id: command_id.to_string(),
        payload_hash: payload_hash.to_string(),
        card_id: card_id.to_string(),
        action_id: action_id.to_string(),
        answers: Vec::new(),
        source: CardActionSource::HostChrome,
        host_facts,
        created_at_ms,
    }
}

#[test]
fn retry_turn_success_resolves_cutoff_and_returns_effect_plan_atomically() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(103);
    open_session(&store, &session_id, "retry-session");

    let cutoff_id = entity(900);
    let card_ids = ids(1, 2);
    let retry = CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: cutoff_id.clone(),
    });
    let authoring = recovery_authoring(&session_id, retry.clone());
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            cutoff_input(&session_id, &card_ids.card_id),
            &CardAuthorScope::Host,
            &authoring,
            card_ids.clone(),
        )
        .expect("open cutoff with card");

    let input = answer_input(
        "cmd-retry",
        "hash-retry",
        &card_ids.card_id,
        "recover",
        CardEffectHostFacts::default(),
        ANSWERED_AT_MS,
    );
    let outcome = store.answer_card(input.clone()).expect("answer retry");
    assert!(outcome.committed);
    assert_eq!(
        outcome.effect_plan,
        Some(CardEffectExecutionPlan::RetryTurn {
            session_id: session_id.clone(),
        })
    );
    let expected_result = CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
        effect: retry.clone(),
    });
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution")
            .expect("present")
            .result,
        expected_result
    );

    assert_eq!(outcome.committed_events.len(), 2);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_CARD_ANSWERED);
    assert_eq!(
        outcome.committed_events[1].event_type,
        EVENT_TURN_CUTOFF_RESOLVED
    );
    assert_eq!(outcome.committed_events[0].seq, 3);
    assert_eq!(outcome.committed_events[1].seq, 4);
    assert_eq!(outcome.committed_events[0].created_at_ms, ANSWERED_AT_MS);
    assert_eq!(outcome.committed_events[1].created_at_ms, ANSWERED_AT_MS);
    assert_eq!(
        outcome.committed_events[0].refs.card_id.as_deref(),
        Some(card_ids.card_id.as_str())
    );
    assert_eq!(
        outcome.committed_events[1].refs.session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert_eq!(
        outcome.committed_events[1].payload.fields.get("cutoffId"),
        Some(&serde_json::json!(cutoff_id))
    );
    assert_eq!(
        outcome.committed_events[1].payload.fields.get("status"),
        Some(&serde_json::json!("resolved"))
    );

    let card = store
        .card_by_id(&card_ids.card_id)
        .expect("card")
        .expect("present");
    assert_eq!(card.status, CardStatus::Answered);
    assert_eq!(card.answered_at_ms, Some(ANSWERED_AT_MS));
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Resolved);
    assert_eq!(cutoff.resolved_at.as_deref(), Some(ANSWERED_AT_RFC3339));
    assert!(
        !store
            .session_is_paused(&session_id)
            .expect("session paused check")
    );
    let all_events = store.events(&events_query()).expect("events");
    assert_eq!(all_events.len(), 4);
    assert_eq!(all_events[0].event_type, EVENT_CARD_CREATED);
    assert_eq!(all_events[1].event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(all_events[2], outcome.committed_events[0]);
    assert_eq!(all_events[3], outcome.committed_events[1]);
    assert_eq!(table_count(&db, "command_receipts"), 1);
    assert_eq!(table_count(&db, "card_resolutions"), 1);

    // Replay with the same command id and payload hash returns the stored
    // result with no new writes, events, or effect plan.
    let replay = store.answer_card(input).expect("replay");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(replay.effect_plan, None);
    assert!(!replay.committed);
    assert_eq!(store.snapshot().expect("snapshot").seq, 4);
    assert_eq!(table_count(&db, "command_receipts"), 1);
    assert_eq!(table_count(&db, "events"), 4);

    // Reusing the command id with a different payload hash conflicts.
    assert!(matches!(
        store.answer_card(answer_input(
            "cmd-retry",
            "hash-different",
            &card_ids.card_id,
            "recover",
            CardEffectHostFacts::default(),
            ANSWERED_AT_MS + 1,
        )),
        Err(StoreError::Conflict)
    ));
    // A different command id against the answered Card is refused.
    assert!(matches!(
        store.answer_card(answer_input(
            "cmd-new",
            "hash-new",
            &card_ids.card_id,
            "recover",
            CardEffectHostFacts::default(),
            ANSWERED_AT_MS + 2,
        )),
        Err(StoreError::CardNotOpen)
    ));
    store.close_clean().expect("close clean");
}

#[test]
fn retry_turn_failed_precondition_records_effect_failed_once_with_cutoff_unchanged() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(113);
    open_session(&store, &session_id, "retry-failed-session");

    let cutoff_id = entity(910);
    let card_ids = ids(11, 12);
    let retry = CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: cutoff_id.clone(),
    });
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            cutoff_input(&session_id, &card_ids.card_id),
            &CardAuthorScope::Host,
            &recovery_authoring(&session_id, retry.clone()),
            card_ids.clone(),
        )
        .expect("open cutoff with card");
    store
        .dismiss_turn_cutoff(&cutoff_id, CUTOFF_CREATED_MS + 10)
        .expect("dismiss cutoff before answer");
    let cutoff_before = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    let events_before = store.events(&events_query()).expect("events").len();

    let input = answer_input(
        "cmd-retry-failed",
        "hash-retry-failed",
        &card_ids.card_id,
        "recover",
        CardEffectHostFacts::default(),
        ANSWERED_AT_MS,
    );
    let outcome = store.answer_card(input.clone()).expect("answer");
    assert!(outcome.committed);
    assert_eq!(outcome.effect_plan, None);
    assert_eq!(outcome.committed_events.len(), 1);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_CARD_ANSWERED);

    let resolution = store
        .card_resolution(&card_ids.card_id)
        .expect("resolution")
        .expect("present");
    assert_eq!(
        resolution.result,
        CardResolutionResult::EffectFailed(CardEffectFailure {
            effect: retry,
            message: "cutoff is not open".to_string(),
        })
    );
    let card = store
        .card_by_id(&card_ids.card_id)
        .expect("card")
        .expect("present");
    assert_eq!(card.status, CardStatus::Answered);
    assert_eq!(
        store.get_turn_cutoff(&cutoff_id).expect("cutoff"),
        Some(cutoff_before)
    );
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before + 1
    );
    assert_eq!(table_count(&db, "command_receipts"), 1);

    // Replay returns the stored failed result without replaying the effect.
    let replay = store.answer_card(input).expect("replay");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(replay.effect_plan, None);
    assert!(!replay.committed);
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before + 1
    );

    // A different command id against the answered Card is refused.
    assert!(matches!(
        store.answer_card(answer_input(
            "cmd-retry-other",
            "hash-retry-other",
            &card_ids.card_id,
            "recover",
            CardEffectHostFacts::default(),
            ANSWERED_AT_MS + 1,
        )),
        Err(StoreError::CardNotOpen)
    ));
    store.close_clean().expect("close clean");
}

#[test]
fn open_provider_settings_succeeds_without_resolving_cutoff_or_cutoff_event() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(123);
    open_session(&store, &session_id, "settings-session");

    let cutoff_id = entity(920);
    let card_ids = ids(21, 22);
    let effect = CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings {
        provider: Provider::Zai,
    });
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            cutoff_input(&session_id, &card_ids.card_id),
            &CardAuthorScope::Host,
            &recovery_authoring(&session_id, effect.clone()),
            card_ids.clone(),
        )
        .expect("open cutoff with card");

    let outcome = store
        .answer_card(answer_input(
            "cmd-settings",
            "hash-settings",
            &card_ids.card_id,
            "recover",
            CardEffectHostFacts::default(),
            ANSWERED_AT_MS,
        ))
        .expect("answer settings");
    assert!(outcome.committed);
    assert_eq!(
        outcome.effect_plan,
        Some(CardEffectExecutionPlan::OpenProviderSettings {
            provider: Provider::Zai,
        })
    );
    assert_eq!(outcome.committed_events.len(), 1);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_CARD_ANSWERED);
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution")
            .expect("present")
            .result,
        CardResolutionResult::EffectSucceeded(CardEffectSucceeded { effect })
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(cutoff.resolved_at, None);
    assert!(store.session_is_paused(&session_id).expect("paused"));
    let events = store.events(&events_query()).expect("events");
    assert!(
        events
            .iter()
            .all(|event| !event.event_type.starts_with("turn_cutoff_res")
                && event.event_type != EVENT_TURN_CUTOFF_DISMISSED)
    );
    store.close_clean().expect("close clean");
}

#[test]
fn open_provider_settings_host_failure_records_effect_failed_without_mutation() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(124);
    open_session(&store, &session_id, "settings-failure-session");
    let cutoff_id = entity(921);
    let card_ids = ids(23, 24);
    let effect = CardEffect::OpenProviderSettings(CardEffectOpenProviderSettings {
        provider: Provider::Deepseek,
    });
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            cutoff_input(&session_id, &card_ids.card_id),
            &CardAuthorScope::Host,
            &recovery_authoring(&session_id, effect.clone()),
            card_ids.clone(),
        )
        .expect("open cutoff with card");

    let outcome = store
        .answer_card(answer_input(
            "cmd-settings-fail",
            "hash-settings-fail",
            &card_ids.card_id,
            "recover",
            CardEffectHostFacts {
                host_failure: Some("  keychain unavailable  ".to_string()),
                ..Default::default()
            },
            ANSWERED_AT_MS,
        ))
        .expect("answer settings failure");
    assert!(outcome.committed);
    assert_eq!(outcome.effect_plan, None);
    assert_eq!(outcome.committed_events.len(), 1);
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution")
            .expect("present")
            .result,
        CardResolutionResult::EffectFailed(CardEffectFailure {
            effect,
            message: "keychain unavailable".to_string(),
        })
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(cutoff.resolved_at, None);
    store.close_clean().expect("close clean");
}

fn zai_mind_assignment() -> RoleAssignment {
    RoleAssignment {
        provider: Provider::Zai,
        model_id: "glm-5.3-flashx".to_string(),
        thinking_level: Some(ThinkingLevel::High),
    }
}

#[test]
fn use_other_provider_writes_override_event_and_resolves_cutoff_atomically() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(133);
    open_session(&store, &session_id, "switch-session");
    store
        .set_setting(
            "model_roles",
            r#"{"drone":{"provider":"deepseek","modelId":"deepseek-v4-flash","thinkingLevel":"high"}}"#,
            SESSION_CREATED_MS,
        )
        .expect("seed sparse roles");

    let cutoff_id = entity(930);
    let card_ids = ids(31, 32);
    let effect = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role: ModelRole::Mind,
        provider: Provider::Zai,
        cutoff_id: Some(cutoff_id.clone()),
    });
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            cutoff_input(&session_id, &card_ids.card_id),
            &CardAuthorScope::Host,
            &recovery_authoring(&session_id, effect.clone()),
            card_ids.clone(),
        )
        .expect("open cutoff with card");

    let assignment = zai_mind_assignment();
    let outcome = store
        .answer_card(answer_input(
            "cmd-switch",
            "hash-switch",
            &card_ids.card_id,
            "recover",
            CardEffectHostFacts {
                other_provider_configured: true,
                other_provider_assignment: Some(assignment.clone()),
                ..Default::default()
            },
            ANSWERED_AT_MS,
        ))
        .expect("answer use other provider");
    assert!(outcome.committed);
    assert_eq!(
        outcome.effect_plan,
        Some(CardEffectExecutionPlan::UseOtherProvider {
            session_id: session_id.clone(),
            role: ModelRole::Mind,
            assignment: assignment.clone(),
        })
    );
    assert_eq!(outcome.committed_events.len(), 3);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_CARD_ANSWERED);
    assert_eq!(
        outcome.committed_events[1].event_type,
        EVENT_MODEL_ROLE_CHANGED
    );
    assert_eq!(
        outcome.committed_events[2].event_type,
        EVENT_TURN_CUTOFF_RESOLVED
    );
    let role_event = &outcome.committed_events[1];
    assert_eq!(
        role_event.actor,
        tessik_contract::EventActor {
            kind: tessik_contract::ActorKind::Host
        }
    );
    assert_eq!(role_event.refs, EventRefs::default());
    assert_eq!(role_event.created_at_ms, ANSWERED_AT_MS);
    assert_eq!(
        role_event.payload.fields.get("role"),
        Some(&serde_json::json!("mind"))
    );
    assert_eq!(
        role_event.payload.fields.get("provider"),
        Some(&serde_json::json!("zai"))
    );
    assert_eq!(
        role_event.payload.fields.get("modelId"),
        Some(&serde_json::json!("glm-5.3-flashx"))
    );
    assert_eq!(
        role_event.payload.fields.get("thinkingLevel"),
        Some(&serde_json::json!("high"))
    );
    assert_eq!(outcome.committed_events[1].seq, 4);
    assert_eq!(outcome.committed_events[2].seq, 5);
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution")
            .expect("present")
            .result,
        CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
            effect: effect.clone()
        })
    );

    let snapshot = store.snapshot().expect("snapshot");
    let roles = snapshot.settings.get("model_roles").expect("stored roles");
    assert_eq!(
        roles.get("mind"),
        Some(&serde_json::to_value(&assignment).expect("assignment json"))
    );
    assert_eq!(
        roles.get("drone"),
        Some(&serde_json::json!({
            "provider": "deepseek",
            "modelId": "deepseek-v4-flash",
            "thinkingLevel": "high",
        }))
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Resolved);
    assert_eq!(cutoff.resolved_at.as_deref(), Some(ANSWERED_AT_RFC3339));
    assert!(!store.session_is_paused(&session_id).expect("paused"));
    assert_eq!(table_count(&db, "command_receipts"), 1);
    store.close_clean().expect("close clean");
}

#[test]
fn use_other_provider_unconfigured_records_failed_effect_without_state_change() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(134);
    open_session(&store, &session_id, "switch-failure-session");

    let cutoff_id = entity(931);
    let card_ids = ids(33, 34);
    let effect = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role: ModelRole::Mind,
        provider: Provider::Zai,
        cutoff_id: Some(cutoff_id.clone()),
    });
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            cutoff_input(&session_id, &card_ids.card_id),
            &CardAuthorScope::Host,
            &recovery_authoring(&session_id, effect.clone()),
            card_ids.clone(),
        )
        .expect("open cutoff with card");

    let input = answer_input(
        "cmd-switch-unconfigured",
        "hash-switch-unconfigured",
        &card_ids.card_id,
        "recover",
        CardEffectHostFacts {
            other_provider_configured: false,
            other_provider_assignment: Some(zai_mind_assignment()),
            ..Default::default()
        },
        ANSWERED_AT_MS,
    );
    let outcome = store.answer_card(input.clone()).expect("answer");
    assert!(outcome.committed);
    assert_eq!(outcome.effect_plan, None);
    assert_eq!(outcome.committed_events.len(), 1);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_CARD_ANSWERED);
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution")
            .expect("present")
            .result,
        CardResolutionResult::EffectFailed(CardEffectFailure {
            effect,
            message: "provider is not configured".to_string(),
        })
    );
    assert!(
        !store
            .snapshot()
            .expect("snapshot")
            .settings
            .contains_key("model_roles")
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(cutoff.resolved_at, None);
    assert!(store.session_is_paused(&session_id).expect("paused"));
    let events = store.events(&events_query()).expect("events");
    assert!(
        events
            .iter()
            .all(|event| event.event_type != EVENT_MODEL_ROLE_CHANGED
                && event.event_type != EVENT_TURN_CUTOFF_RESOLVED)
    );

    let replay = store.answer_card(input).expect("replay");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(replay.effect_plan, None);
    assert!(!replay.committed);
    store.close_clean().expect("close clean");
}

fn special_circumstances_zai_assignment() -> RoleAssignment {
    repin_role_assignment(ModelRole::SpecialCircumstances, Provider::Zai)
        .expect("re-pin special circumstances to zai")
}

#[test]
fn use_other_provider_without_cutoff_applies_role_override_only() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(136);
    open_session(&store, &session_id, "role-only-session");
    let session_before = store
        .get_session(&session_id)
        .expect("session")
        .expect("present");

    let card_ids = ids(37, 38);
    let effect = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role: ModelRole::SpecialCircumstances,
        provider: Provider::Zai,
        cutoff_id: None,
    });
    store
        .emit_card(
            &CardAuthorScope::Host,
            &recovery_authoring(&session_id, effect.clone()),
            card_ids.clone(),
            SESSION_CREATED_MS,
        )
        .expect("emit cutoff-free provider card");

    let assignment = special_circumstances_zai_assignment();
    let input = answer_input(
        "cmd-role-only",
        "hash-role-only",
        &card_ids.card_id,
        "recover",
        CardEffectHostFacts {
            other_provider_configured: true,
            other_provider_assignment: Some(assignment.clone()),
            ..Default::default()
        },
        ANSWERED_AT_MS,
    );
    let outcome = store
        .answer_card(input.clone())
        .expect("answer role-only override");
    assert!(outcome.committed);
    assert_eq!(
        outcome.effect_plan,
        Some(CardEffectExecutionPlan::OverrideRole {
            role: ModelRole::SpecialCircumstances,
            assignment: assignment.clone(),
        })
    );

    // The commit is exactly the answer plus the role override: no cutoff
    // event appears because no turn was paused.
    assert_eq!(outcome.committed_events.len(), 2);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_CARD_ANSWERED);
    assert_eq!(
        outcome.committed_events[1].event_type,
        EVENT_MODEL_ROLE_CHANGED
    );
    assert_eq!(outcome.committed_events[0].seq, 2);
    assert_eq!(outcome.committed_events[1].seq, 3);
    assert_eq!(outcome.committed_events[0].created_at_ms, ANSWERED_AT_MS);
    assert_eq!(outcome.committed_events[1].created_at_ms, ANSWERED_AT_MS);
    let role_event = &outcome.committed_events[1];
    assert_eq!(
        role_event.actor,
        tessik_contract::EventActor {
            kind: tessik_contract::ActorKind::Host
        }
    );
    assert_eq!(role_event.refs, EventRefs::default());
    assert_eq!(
        role_event.payload.fields.get("role"),
        Some(&serde_json::json!("special_circumstances"))
    );
    assert_eq!(
        role_event.payload.fields.get("provider"),
        Some(&serde_json::json!("zai"))
    );
    assert_eq!(
        role_event.payload.fields.get("modelId"),
        Some(&serde_json::json!("glm-5.3-flashx"))
    );
    assert_eq!(
        role_event.payload.fields.get("thinkingLevel"),
        Some(&serde_json::json!("high"))
    );
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution")
            .expect("present")
            .result,
        CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
            effect: effect.clone()
        })
    );

    // The override lands only in the sparse model_roles settings.
    let snapshot = store.snapshot().expect("snapshot");
    let roles = snapshot.settings.get("model_roles").expect("stored roles");
    assert_eq!(
        roles.get("special_circumstances"),
        Some(&serde_json::to_value(&assignment).expect("assignment json"))
    );

    // No cutoff row is created or changed and the Session is untouched.
    assert_eq!(table_count(&db, "turn_cutoffs"), 0);
    assert_eq!(table_count(&db, "command_receipts"), 1);
    assert_eq!(table_count(&db, "card_resolutions"), 1);
    assert!(!store.session_is_paused(&session_id).expect("paused"));
    assert_eq!(
        store
            .get_session(&session_id)
            .expect("session")
            .expect("present"),
        session_before
    );

    // Replay returns the stored result without another override event.
    let replay = store.answer_card(input).expect("replay");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(replay.effect_plan, None);
    assert!(!replay.committed);
    let all_events = store.events(&events_query()).expect("events");
    assert_eq!(all_events.len(), 3);
    assert_eq!(all_events[0].event_type, EVENT_CARD_CREATED);
    assert_eq!(all_events[1], outcome.committed_events[0]);
    assert_eq!(all_events[2], outcome.committed_events[1]);
    assert_eq!(table_count(&db, "events"), 3);
    store.close_clean().expect("close clean");
}

#[test]
fn use_other_provider_without_cutoff_unconfigured_records_failed_effect_without_state_change() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(137);
    open_session(&store, &session_id, "role-only-failure-session");

    let card_ids = ids(39, 40);
    let effect = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role: ModelRole::SpecialCircumstances,
        provider: Provider::Zai,
        cutoff_id: None,
    });
    store
        .emit_card(
            &CardAuthorScope::Host,
            &recovery_authoring(&session_id, effect.clone()),
            card_ids.clone(),
            SESSION_CREATED_MS,
        )
        .expect("emit cutoff-free provider card");

    let input = answer_input(
        "cmd-role-only-unconfigured",
        "hash-role-only-unconfigured",
        &card_ids.card_id,
        "recover",
        CardEffectHostFacts {
            other_provider_configured: false,
            other_provider_assignment: Some(special_circumstances_zai_assignment()),
            ..Default::default()
        },
        ANSWERED_AT_MS,
    );
    let outcome = store.answer_card(input.clone()).expect("answer");
    assert!(outcome.committed);
    assert_eq!(outcome.effect_plan, None);
    assert_eq!(outcome.committed_events.len(), 1);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_CARD_ANSWERED);
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution")
            .expect("present")
            .result,
        CardResolutionResult::EffectFailed(CardEffectFailure {
            effect,
            message: "provider is not configured".to_string(),
        })
    );
    assert!(
        !store
            .snapshot()
            .expect("snapshot")
            .settings
            .contains_key("model_roles")
    );
    assert_eq!(table_count(&db, "turn_cutoffs"), 0);
    let events = store.events(&events_query()).expect("events");
    assert!(
        events
            .iter()
            .all(|event| event.event_type != EVENT_MODEL_ROLE_CHANGED
                && event.event_type != EVENT_TURN_CUTOFF_RESOLVED
                && event.event_type != EVENT_TURN_CUTOFF_DISMISSED)
    );

    let replay = store.answer_card(input).expect("replay");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(replay.effect_plan, None);
    assert!(!replay.committed);
    store.close_clean().expect("close clean");
}

fn prepared_new_session(
    previous_session_id: &str,
    id: &str,
    session_dir: &str,
    created_at_ms: i64,
) -> PreparedNewSession {
    PreparedNewSession {
        previous_session_id: previous_session_id.to_string(),
        id: id.to_string(),
        kind: SessionKind::Mind,
        session_dir: session_dir.to_string(),
        native_session_file: format!("native-{id}.jsonl"),
        stamp: hash('d'),
        prompt_hash: hash('e'),
        tools_hash: hash('f'),
        cwd: "/work/next".to_string(),
        created_at_ms,
    }
}

#[test]
fn start_new_session_renews_session_and_dismisses_cutoff_atomically() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let old_session_id = entity(143);
    let new_session_id = entity(144);
    open_session(&store, &old_session_id, "start-new-session");

    let cutoff_id = entity(940);
    let card_ids = ids(41, 42);
    let effect = CardEffect::StartNewSession(tessik_contract::CardEffectStartNewSession {
        cutoff_id: cutoff_id.clone(),
    });
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            cutoff_input(&old_session_id, &card_ids.card_id),
            &CardAuthorScope::Host,
            &recovery_authoring(&old_session_id, effect.clone()),
            card_ids.clone(),
        )
        .expect("open cutoff with card");

    let prepared = prepared_new_session(
        &old_session_id,
        &new_session_id,
        "start-new-session",
        ANSWERED_AT_MS,
    );
    let input = answer_input(
        "cmd-start-new",
        "hash-start-new",
        &card_ids.card_id,
        "recover",
        CardEffectHostFacts {
            prepared_new_session: Some(prepared.clone()),
            ..Default::default()
        },
        ANSWERED_AT_MS,
    );
    let outcome = store.answer_card(input.clone()).expect("answer start new");
    assert!(outcome.committed);
    assert_eq!(
        outcome.effect_plan,
        Some(CardEffectExecutionPlan::StartNewSession {
            previous_session_id: old_session_id.clone(),
            session_id: new_session_id.clone(),
            session_dir: "start-new-session".to_string(),
        })
    );
    assert_eq!(outcome.committed_events.len(), 3);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_CARD_ANSWERED);
    assert_eq!(
        outcome.committed_events[1].event_type,
        EVENT_SESSION_RENEWED
    );
    assert_eq!(
        outcome.committed_events[2].event_type,
        EVENT_TURN_CUTOFF_DISMISSED
    );
    assert_eq!(outcome.committed_events[0].seq, 3);
    assert_eq!(outcome.committed_events[1].seq, 4);
    assert_eq!(outcome.committed_events[2].seq, 5);
    assert_eq!(
        outcome.committed_events[1]
            .payload
            .fields
            .get("previousSessionId"),
        Some(&serde_json::json!(old_session_id))
    );
    assert_eq!(
        outcome.committed_events[1].payload.fields.get("sessionId"),
        Some(&serde_json::json!(new_session_id))
    );
    assert_eq!(
        outcome.committed_events[1].payload.fields.get("reason"),
        Some(&serde_json::json!("context_overflow"))
    );
    assert_eq!(
        outcome.committed_events[2].payload.fields.get("cutoffId"),
        Some(&serde_json::json!(cutoff_id))
    );
    assert_eq!(
        outcome.committed_events[2].payload.fields.get("status"),
        Some(&serde_json::json!("dismissed"))
    );
    assert_eq!(
        outcome.committed_events[2].refs.card_id.as_deref(),
        Some(card_ids.card_id.as_str())
    );
    assert_eq!(
        outcome.committed_events[2].refs.session_id.as_deref(),
        Some(old_session_id.as_str())
    );
    assert_eq!(outcome.committed_events[1].created_at_ms, ANSWERED_AT_MS);
    assert_eq!(outcome.committed_events[2].created_at_ms, ANSWERED_AT_MS);

    let old_session = store
        .get_session(&old_session_id)
        .expect("old session")
        .expect("present");
    assert_eq!(old_session.status, tessik_core::SessionRowStatus::Closed);
    assert_eq!(old_session.closed_at_ms, Some(ANSWERED_AT_MS));
    assert_eq!(old_session.updated_at_ms, ANSWERED_AT_MS);
    let new_session = store
        .get_session(&new_session_id)
        .expect("new session")
        .expect("present");
    assert_eq!(new_session.status, tessik_core::SessionRowStatus::Open);
    assert_eq!(new_session.id, new_session_id);
    assert_eq!(new_session.kind, SessionKind::Mind);
    assert_eq!(new_session.drone_id, old_session.drone_id);
    assert_eq!(new_session.session_dir, prepared.session_dir);
    assert_eq!(
        new_session.native_session_file,
        prepared.native_session_file
    );
    assert_eq!(new_session.stamp, prepared.stamp);
    assert_eq!(new_session.prompt_hash, prepared.prompt_hash);
    assert_eq!(new_session.tools_hash, prepared.tools_hash);
    assert_eq!(new_session.cwd, prepared.cwd);
    assert_eq!(new_session.created_at_ms, ANSWERED_AT_MS);
    assert_eq!(new_session.closed_at_ms, None);
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Dismissed);
    assert_eq!(cutoff.resolved_at.as_deref(), Some(ANSWERED_AT_RFC3339));
    assert!(
        store
            .get_open_turn_cutoff(&old_session_id)
            .expect("open cutoff")
            .is_none()
    );
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution")
            .expect("present")
            .result,
        CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
            effect: effect.clone()
        })
    );

    // Replay returns the stored result without renewing again or replaying
    // the effect plan.
    let replay = store.answer_card(input).expect("replay");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(replay.effect_plan, None);
    assert!(!replay.committed);
    assert_eq!(
        store
            .get_session(&old_session_id)
            .expect("old")
            .expect("row"),
        old_session
    );
    assert_eq!(
        store
            .get_session(&new_session_id)
            .expect("new")
            .expect("row"),
        new_session
    );
    store.close_clean().expect("close clean");
}

#[test]
fn start_new_session_invalid_prepared_facts_records_effect_failed_without_changes() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let old_session_id = entity(145);
    let new_session_id = entity(146);
    open_session(&store, &old_session_id, "invalid-new-session");

    let cutoff_id = entity(941);
    let card_ids = ids(43, 44);
    let effect = CardEffect::StartNewSession(tessik_contract::CardEffectStartNewSession {
        cutoff_id: cutoff_id.clone(),
    });
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            cutoff_input(&old_session_id, &card_ids.card_id),
            &CardAuthorScope::Host,
            &recovery_authoring(&old_session_id, effect.clone()),
            card_ids.clone(),
        )
        .expect("open cutoff with card");
    let old_session_before = store
        .get_session(&old_session_id)
        .expect("old session")
        .expect("present");
    let cutoff_before = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");

    // Missing prepared facts.
    let outcome = store
        .answer_card(answer_input(
            "cmd-no-prepared",
            "hash-no-prepared",
            &card_ids.card_id,
            "recover",
            CardEffectHostFacts::default(),
            ANSWERED_AT_MS,
        ))
        .expect("answer without prepared facts");
    assert!(outcome.committed);
    assert_eq!(outcome.effect_plan, None);
    assert_eq!(outcome.committed_events.len(), 1);
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution")
            .expect("present")
            .result,
        CardResolutionResult::EffectFailed(CardEffectFailure {
            effect: effect.clone(),
            message: "new session was not prepared".to_string(),
        })
    );
    assert_eq!(
        store
            .get_session(&old_session_id)
            .expect("old session")
            .expect("present"),
        old_session_before
    );
    assert_eq!(
        store.get_session(&new_session_id).expect("new session"),
        None
    );
    assert_eq!(
        store.get_turn_cutoff(&cutoff_id).expect("cutoff"),
        Some(cutoff_before)
    );

    // A prepared session targeting the wrong previous Session is also a
    // failed precondition and leaves state unchanged.
    store
        .dismiss_turn_cutoff(&cutoff_id, CUTOFF_CREATED_MS + 50)
        .expect("dismiss first cutoff");
    let other_cutoff_id = entity(942);
    let other_card_ids = ids(45, 46);
    store
        .open_turn_cutoff_with_card(
            &other_cutoff_id,
            cutoff_input(&old_session_id, &other_card_ids.card_id),
            &CardAuthorScope::Host,
            &recovery_authoring(
                &old_session_id,
                CardEffect::StartNewSession(tessik_contract::CardEffectStartNewSession {
                    cutoff_id: other_cutoff_id.clone(),
                }),
            ),
            other_card_ids.clone(),
        )
        .expect("second cutoff with card");
    let mismatch = prepared_new_session(
        &entity(999),
        &new_session_id,
        "invalid-new-session",
        ANSWERED_AT_MS,
    );
    let mismatch_outcome = store
        .answer_card(answer_input(
            "cmd-wrong-previous",
            "hash-wrong-previous",
            &other_card_ids.card_id,
            "recover",
            CardEffectHostFacts {
                prepared_new_session: Some(mismatch),
                ..Default::default()
            },
            ANSWERED_AT_MS,
        ))
        .expect("answer mismatch");
    assert!(mismatch_outcome.committed);
    assert_eq!(mismatch_outcome.effect_plan, None);
    assert_eq!(mismatch_outcome.committed_events.len(), 1);
    assert_eq!(
        store
            .card_resolution(&other_card_ids.card_id)
            .expect("resolution")
            .expect("present")
            .result,
        CardResolutionResult::EffectFailed(CardEffectFailure {
            effect: CardEffect::StartNewSession(tessik_contract::CardEffectStartNewSession {
                cutoff_id: other_cutoff_id.clone(),
            }),
            message: "new session does not replace the cutoff session".to_string(),
        })
    );
    assert_eq!(
        store.get_session(&new_session_id).expect("new session"),
        None
    );
    assert_eq!(
        store
            .get_turn_cutoff(&other_cutoff_id)
            .expect("other cutoff")
            .expect("present")
            .status,
        TurnCutoffStatus::Open
    );
    store.close_clean().expect("close clean");
}

const DISMISSED_AT_MS: i64 = 1_700_000_003_000;
const REVISED_AT_MS: i64 = 1_700_000_004_000;
const CLOSED_AT_MS: i64 = 1_700_000_005_000;

fn setup_recovery_card(
    store: &Store,
    session_id: &str,
    session_dir: &str,
    cutoff_id: &str,
    card_ids: &CardIds,
    effect: CardEffect,
    cutoff_created_ms: i64,
) {
    open_session(store, session_id, session_dir);
    let mut input = cutoff_input(session_id, &card_ids.card_id);
    input.created_at_ms = cutoff_created_ms;
    store
        .open_turn_cutoff_with_card(
            cutoff_id,
            input,
            &CardAuthorScope::Host,
            &recovery_authoring(session_id, effect),
            card_ids.clone(),
        )
        .expect("open cutoff with card");
}

#[test]
fn withdrawing_card_dismisses_linked_open_cutoff_in_same_transaction() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(153);
    let cutoff_id = entity(950);
    let card_ids = ids(51, 52);
    let effect = CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: cutoff_id.clone(),
    });
    setup_recovery_card(
        &store,
        &session_id,
        "withdraw-session",
        &cutoff_id,
        &card_ids,
        effect,
        CUTOFF_CREATED_MS,
    );

    let outcome = store
        .withdraw_card(&CardAuthorScope::Host, &card_ids.card_id, DISMISSED_AT_MS)
        .expect("withdraw card");
    assert_eq!(outcome.card.status, CardStatus::Withdrawn);
    assert_eq!(outcome.committed_events.len(), 2);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_CARD_WITHDRAWN);
    assert_eq!(
        outcome.committed_events[1].event_type,
        EVENT_TURN_CUTOFF_DISMISSED
    );
    assert_eq!(
        outcome.committed_events[1].seq,
        outcome.committed_events[0].seq + 1
    );
    assert_eq!(outcome.committed_events[1].created_at_ms, DISMISSED_AT_MS);
    assert_eq!(
        outcome.committed_events[1].refs.card_id.as_deref(),
        Some(card_ids.card_id.as_str())
    );
    assert_eq!(
        outcome.committed_events[1].refs.session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert_eq!(
        outcome.committed_events[1].payload.fields.get("cutoffId"),
        Some(&serde_json::json!(cutoff_id))
    );
    assert_eq!(
        outcome.committed_events[1].payload.fields.get("status"),
        Some(&serde_json::json!("dismissed"))
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Dismissed);
    assert_eq!(
        cutoff.resolved_at.as_deref(),
        Some("2023-11-14T22:13:23.000Z")
    );
    assert!(!store.session_is_paused(&session_id).expect("paused"));
    let stored_events = store.events(&events_query()).expect("events");
    assert_eq!(stored_events.len(), 4);
    assert_eq!(stored_events[2], outcome.committed_events[0]);
    assert_eq!(stored_events[3], outcome.committed_events[1]);

    // The view command path uses the same transactional withdrawal and
    // dismissal behavior.
    let view_session_id = entity(154);
    let view_cutoff_id = entity(951);
    let view_card_ids = ids(53, 54);
    setup_recovery_card(
        &store,
        &view_session_id,
        "withdraw-view-session",
        &view_cutoff_id,
        &view_card_ids,
        CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: view_cutoff_id.clone(),
        }),
        CUTOFF_CREATED_MS,
    );
    let view_outcome = store
        .withdraw_card_command(WithdrawCardInput {
            command_id: "cmd-withdraw".to_string(),
            payload_hash: "hash-withdraw".to_string(),
            card_id: view_card_ids.card_id.clone(),
            created_at_ms: DISMISSED_AT_MS + 10,
        })
        .expect("withdraw view command");
    assert_eq!(view_outcome.committed_events.len(), 2);
    assert_eq!(
        view_outcome.committed_events[0].event_type,
        EVENT_CARD_WITHDRAWN
    );
    assert_eq!(
        view_outcome.committed_events[1].event_type,
        EVENT_TURN_CUTOFF_DISMISSED
    );
    assert_eq!(
        store
            .get_turn_cutoff(&view_cutoff_id)
            .expect("cutoff")
            .expect("present")
            .status,
        TurnCutoffStatus::Dismissed
    );
    store.close_clean().expect("close clean");
}

#[test]
fn revising_card_to_drop_cutoff_effect_dismisses_cutoff_but_retained_reference_keeps_it_open() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(163);
    let cutoff_id = entity(952);
    let card_ids = ids(61, 62);
    let effect = CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: cutoff_id.clone(),
    });
    setup_recovery_card(
        &store,
        &session_id,
        "revise-session",
        &cutoff_id,
        &card_ids,
        effect.clone(),
        CUTOFF_CREATED_MS,
    );

    // Revising while the new actions still reference the linked cutoff keeps
    // the cutoff open and emits only the revision event.
    let retention = store
        .revise_card(
            &CardAuthorScope::Host,
            &card_ids.card_id,
            &entity(63),
            &CardRevisionChange {
                title: Some("Still retrying".to_string()),
                body: None,
                actions: Some(vec![
                    action("recover", "Recover again", Some(true), Some(effect)),
                    action("decline", "Decline", Some(false), None),
                ]),
                evidence: None,
            },
            REVISED_AT_MS,
        )
        .expect("revision retaining reference");
    assert_eq!(retention.committed_events.len(), 1);
    assert_eq!(retention.committed_events[0].event_type, EVENT_CARD_REVISED);
    assert_eq!(
        store
            .get_turn_cutoff(&cutoff_id)
            .expect("cutoff")
            .expect("present")
            .status,
        TurnCutoffStatus::Open
    );

    // Revising so the new actions no longer reference the linked cutoff
    // dismisses it in the same transaction.
    let superseded = store
        .revise_card(
            &CardAuthorScope::Host,
            &card_ids.card_id,
            &entity(64),
            &CardRevisionChange {
                title: Some("No longer retrying".to_string()),
                body: None,
                actions: Some(vec![action("decline", "Decline", Some(true), None)]),
                evidence: None,
            },
            REVISED_AT_MS + 10,
        )
        .expect("revision superseding cutoff");
    assert_eq!(superseded.committed_events.len(), 2);
    assert_eq!(
        superseded.committed_events[0].event_type,
        EVENT_CARD_REVISED
    );
    assert_eq!(
        superseded.committed_events[1].event_type,
        EVENT_TURN_CUTOFF_DISMISSED
    );
    assert_eq!(
        superseded.committed_events[1].created_at_ms,
        REVISED_AT_MS + 10
    );
    assert_eq!(superseded.card.status, CardStatus::Open);
    assert_eq!(superseded.card.current_revision_id, entity(64));
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Dismissed);
    assert_eq!(
        cutoff.resolved_at.as_deref(),
        Some("2023-11-14T22:13:24.010Z")
    );
    assert!(!store.session_is_paused(&session_id).expect("paused"));
    store.close_clean().expect("close clean");
}

#[test]
fn renewing_session_dismisses_its_open_cutoff_after_renewed_event() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(173);
    let cutoff_id = entity(953);
    let card_ids = ids(71, 72);
    setup_recovery_card(
        &store,
        &session_id,
        "renew-dismiss-session",
        &cutoff_id,
        &card_ids,
        CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: cutoff_id.clone(),
        }),
        CUTOFF_CREATED_MS,
    );

    let new_session_id = entity(174);
    let outcome = store
        .renew_session(RenewSessionRecord {
            previous_session_id: session_id.clone(),
            id: new_session_id.clone(),
            kind: SessionKind::Mind,
            session_dir: "renew-dismiss-session".to_string(),
            native_session_file: "native-reloaded.jsonl".to_string(),
            stamp: hash('1'),
            prompt_hash: hash('2'),
            tools_hash: hash('3'),
            cwd: "/work".to_string(),
            reason: SessionRenewedReason::PromptChanged,
            resume_failure: None,
            created_at_ms: CLOSED_AT_MS,
        })
        .expect("renew session");
    assert_eq!(
        outcome.previous.status,
        tessik_core::SessionRowStatus::Closed
    );
    assert_eq!(outcome.current.status, tessik_core::SessionRowStatus::Open);
    assert_eq!(outcome.committed_events.len(), 2);
    assert_eq!(
        outcome.committed_events[0].event_type,
        EVENT_SESSION_RENEWED
    );
    assert_eq!(
        outcome.committed_events[1].event_type,
        EVENT_TURN_CUTOFF_DISMISSED
    );
    assert_eq!(outcome.committed_events[0].seq, 3);
    assert_eq!(outcome.committed_events[1].seq, 4);
    assert_eq!(outcome.committed_events[0].created_at_ms, CLOSED_AT_MS);
    assert_eq!(outcome.committed_events[1].created_at_ms, CLOSED_AT_MS);
    assert_eq!(
        outcome.committed_events[0]
            .payload
            .fields
            .get("previousSessionId"),
        Some(&serde_json::json!(session_id))
    );
    assert_eq!(
        outcome.committed_events[0].payload.fields.get("sessionId"),
        Some(&serde_json::json!(new_session_id))
    );
    assert_eq!(
        outcome.committed_events[1].payload.fields.get("cutoffId"),
        Some(&serde_json::json!(cutoff_id))
    );
    assert_eq!(
        outcome.committed_events[1].payload.fields.get("status"),
        Some(&serde_json::json!("dismissed"))
    );
    assert_eq!(
        outcome.committed_events[1].refs.session_id.as_deref(),
        Some(session_id.as_str())
    );
    let events = store.events(&events_query()).expect("events");
    assert_eq!(events.len(), 4);
    assert_eq!(events[0].event_type, EVENT_CARD_CREATED);
    assert_eq!(events[1].event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(events[2].event_type, EVENT_SESSION_RENEWED);
    assert_eq!(events[3].event_type, EVENT_TURN_CUTOFF_DISMISSED);
    assert_eq!(events[3].created_at_ms, CLOSED_AT_MS);
    assert_eq!(
        events[3].payload.fields.get("cutoffId"),
        Some(&serde_json::json!(cutoff_id))
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Dismissed);
    assert!(!store.session_is_paused(&session_id).expect("paused"));
    store.close_clean().expect("close clean");
}

#[test]
fn renewal_dismissal_event_failure_rolls_back_renewal_and_cutoff() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(175);
    let cutoff_id = entity(954);
    let card_ids = ids(73, 74);
    setup_recovery_card(
        &store,
        &session_id,
        "renew-rollback-session",
        &cutoff_id,
        &card_ids,
        CardEffect::RetryTurn(CardEffectRetryTurn {
            cutoff_id: cutoff_id.clone(),
        }),
        CUTOFF_CREATED_MS,
    );
    let admin = Connection::open(&db).expect("admin open");
    admin
        .execute_batch(
            "CREATE TRIGGER fail_turn_cutoff_dismissed_event
             BEFORE INSERT ON events
             WHEN NEW.type = 'turn_cutoff_dismissed'
             BEGIN SELECT RAISE(ABORT, 'dismissal event failure'); END;",
        )
        .expect("install failure trigger");

    let new_session_id = entity(176);
    let failed = store.renew_session(RenewSessionRecord {
        previous_session_id: session_id.clone(),
        id: new_session_id.clone(),
        kind: SessionKind::Mind,
        session_dir: "renew-rollback-session".to_string(),
        native_session_file: "native-reloaded.jsonl".to_string(),
        stamp: hash('1'),
        prompt_hash: hash('2'),
        tools_hash: hash('3'),
        cwd: "/work".to_string(),
        reason: SessionRenewedReason::PromptChanged,
        resume_failure: None,
        created_at_ms: CLOSED_AT_MS,
    });
    assert!(failed.is_err(), "dismissal event failure must fail renewal");

    let previous = store
        .get_session(&session_id)
        .expect("session")
        .expect("previous row");
    assert_eq!(previous.status, tessik_core::SessionRowStatus::Open);
    assert_eq!(previous.closed_at_ms, None);
    assert_eq!(previous.updated_at_ms, SESSION_CREATED_MS);
    assert_eq!(store.get_session(&new_session_id).expect("new"), None);
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Open);
    let events = store.events(&events_query()).expect("events");
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].event_type, EVENT_CARD_CREATED);
    assert_eq!(events[1].event_type, EVENT_TURN_CUTOFF_OPENED);
    store.close_clean().expect("close clean");
}

#[test]
fn forced_mid_transaction_failure_rolls_back_card_resolution_effect_and_receipt() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = entity(193);
    open_session(&store, &session_id, "rollback-effect-session");
    let cutoff_id = entity(960);
    let card_ids = ids(91, 92);
    let effect = CardEffect::UseOtherProvider(CardEffectUseOtherProvider {
        target_role: ModelRole::Mind,
        provider: Provider::Zai,
        cutoff_id: Some(cutoff_id.clone()),
    });
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            cutoff_input(&session_id, &card_ids.card_id),
            &CardAuthorScope::Host,
            &recovery_authoring(&session_id, effect.clone()),
            card_ids.clone(),
        )
        .expect("open cutoff with card");
    let card_before = store
        .card_by_id(&card_ids.card_id)
        .expect("card")
        .expect("present");
    let cutoff_before = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff")
        .expect("present");
    let session_before = store
        .get_session(&session_id)
        .expect("session")
        .expect("present");
    let events_before = store.events(&events_query()).expect("events");

    let admin = Connection::open(&db).expect("admin open");
    admin
        .execute_batch(
            "PRAGMA busy_timeout = 5000;
             CREATE TRIGGER fail_cutoff_resolved_event
             BEFORE INSERT ON events
             WHEN NEW.type = 'turn_cutoff_resolved'
             BEGIN
                 SELECT RAISE(ABORT, 'forced cutoff resolved failure');
             END;",
        )
        .expect("install failure trigger");

    let input = answer_input(
        "cmd-rollback-effect",
        "hash-rollback-effect",
        &card_ids.card_id,
        "recover",
        CardEffectHostFacts {
            other_provider_configured: true,
            other_provider_assignment: Some(zai_mind_assignment()),
            ..Default::default()
        },
        ANSWERED_AT_MS,
    );
    let error = store
        .answer_card(input.clone())
        .expect_err("forced effect rollback");
    assert!(matches!(
        error,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));

    assert_eq!(
        store
            .card_by_id(&card_ids.card_id)
            .expect("card")
            .expect("present"),
        card_before
    );
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution"),
        None
    );
    assert_eq!(
        store
            .get_turn_cutoff(&cutoff_id)
            .expect("cutoff")
            .expect("present"),
        cutoff_before
    );
    assert_eq!(
        store
            .get_session(&session_id)
            .expect("session")
            .expect("present"),
        session_before
    );
    assert!(
        !store
            .snapshot()
            .expect("snapshot")
            .settings
            .contains_key("model_roles")
    );
    assert_eq!(
        store.events(&events_query()).expect("events"),
        events_before
    );
    assert_eq!(table_count(&db, "command_receipts"), 0);
    assert_eq!(table_count(&db, "card_resolutions"), 0);

    admin
        .execute_batch("DROP TRIGGER fail_cutoff_resolved_event;")
        .expect("drop trigger");
    drop(admin);

    let outcome = store.answer_card(input).expect("answer after rollback");
    assert_eq!(outcome.committed_events.len(), 3);
    assert_eq!(outcome.committed_events[0].seq, 3);
    assert_eq!(outcome.committed_events[2].seq, 5);
    assert_eq!(table_count(&db, "command_receipts"), 1);
    let roles = store
        .snapshot()
        .expect("snapshot")
        .settings
        .get("model_roles")
        .cloned()
        .expect("roles written");
    assert_eq!(
        roles.get("mind"),
        Some(&serde_json::to_value(zai_mind_assignment()).expect("assignment json"))
    );
    store.close_clean().expect("close clean");
}
