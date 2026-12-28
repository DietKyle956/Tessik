use rusqlite::{Connection, params};
use tempfile::tempdir;
use tessik_contract::{
    ActorKind, CardActionAuthoring, CardAnswer, CardAnswered, CardAnsweredPayload,
    CardAnsweredWakePayload, CardAuthor, CardAuthoring, CardEffect, CardEffectFailure,
    CardEffectRetryTurn, CardEffectSucceeded, CardResolution, CardResolutionResult, CardStatus,
    CommandResult, EVENT_CARD_ANSWERED, EventActor, EventPayload, EventRefs, Wake, WakeKind,
    WakePayload, WakeRecipient, WakeStatus,
};
use tessik_core::{CardActionSource, CardAuthorScope, CardIds, CardResolutionError};
use tessik_store::{
    AnswerCardInput, AnswerCardPreparation, EventsQuery, SUPPORTED_SCHEMA_VERSION, Store,
    StoreError,
};

fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

fn retry_turn_effect() -> CardEffect {
    CardEffect::RetryTurn(CardEffectRetryTurn {
        cutoff_id: entity(900),
    })
}

fn ids(card: u128, revision: u128) -> CardIds {
    CardIds {
        card_id: entity(card),
        revision_id: entity(revision),
    }
}

fn action(
    id: &str,
    label: &str,
    default: Option<bool>,
    danger: Option<bool>,
    declines: Option<bool>,
    effect: Option<CardEffect>,
) -> CardActionAuthoring {
    CardActionAuthoring {
        id: id.to_string(),
        label: label.to_string(),
        default,
        danger,
        declines,
        effect,
    }
}

fn host_effect_authoring(title: &str) -> CardAuthoring {
    CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: None,
        session_id: Some(entity(103)),
        title: title.to_string(),
        body: "effect body".to_string(),
        actions: vec![
            action(
                "retry",
                "Retry",
                Some(true),
                None,
                None,
                Some(retry_turn_effect()),
            ),
            action(
                "decline",
                "Decline",
                Some(false),
                Some(true),
                Some(true),
                None,
            ),
        ],
        evidence: None,
    }
}

fn agent_authoring(
    title: &str,
    project_id: Option<String>,
    task_id: Option<String>,
    drone_id: Option<String>,
    session_id: Option<String>,
) -> CardAuthoring {
    CardAuthoring {
        project_id,
        task_id,
        drone_id,
        session_id,
        title: title.to_string(),
        body: "question body".to_string(),
        actions: vec![
            action("approve", "Approve", Some(true), None, None, None),
            action(
                "decline",
                "Decline",
                Some(false),
                Some(true),
                Some(true),
                None,
            ),
        ],
        evidence: None,
    }
}

fn note_authoring(title: &str) -> CardAuthoring {
    CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: title.to_string(),
        body: "note body".to_string(),
        actions: Vec::new(),
        evidence: None,
    }
}

fn answer_input(
    command_id: &str,
    payload_hash: &str,
    card_id: &str,
    action_id: &str,
    answers: Vec<CardAnswer>,
    result: CardResolutionResult,
    created_at_ms: i64,
) -> AnswerCardInput {
    AnswerCardInput {
        command_id: command_id.to_string(),
        payload_hash: payload_hash.to_string(),
        card_id: card_id.to_string(),
        action_id: action_id.to_string(),
        answers,
        source: CardActionSource::HostChrome,
        result,
        created_at_ms,
    }
}

fn events_for_card(store: &Store, card_id: &str) -> Vec<tessik_store::StoredEvent> {
    store
        .events(&EventsQuery {
            card_id: Some(card_id.to_string()),
            limit: 100,
            ..Default::default()
        })
        .expect("events for card")
}

fn table_count(db: &std::path::Path, table: &str) -> i64 {
    let conn = Connection::open(db).expect("direct open");
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .expect("count rows")
}

#[test]
fn answer_host_effect_card_commits_resolution_event_and_receipt_without_wake() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let card_ids = ids(1, 2);
    let emitted = store
        .emit_card(
            &CardAuthorScope::Host,
            &host_effect_authoring("Retry provider"),
            card_ids.clone(),
            1_000,
        )
        .expect("emit host card");
    let answered_at = 2_000i64;
    let command_id = entity(10);
    let payload_hash = "hash-1";

    let prepared = store
        .prepare_answer_card(
            &command_id,
            payload_hash,
            &card_ids.card_id,
            "retry",
            &[],
            CardActionSource::HostChrome,
        )
        .expect("prepare stable");
    match prepared {
        AnswerCardPreparation::Ready(plan) => {
            assert_eq!(plan.card_id, card_ids.card_id);
            assert_eq!(plan.revision_id, card_ids.revision_id);
            assert_eq!(plan.action_id, "retry");
            assert!(plan.answers.is_empty());
            assert_eq!(plan.effect, Some(retry_turn_effect()));
            assert_eq!(plan.author, CardAuthor::Host);
        }
        other => panic!("unexpected preparation: {other:?}"),
    }

    let outcome = store
        .answer_card(answer_input(
            &command_id,
            payload_hash,
            &card_ids.card_id,
            "retry",
            Vec::new(),
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: retry_turn_effect(),
            }),
            answered_at,
        ))
        .expect("answer card");

    let resolution_id = match &outcome.result {
        CommandResult::CardAnswered(CardAnswered {
            card_id,
            resolution_id,
        }) => {
            assert_eq!(card_id, &card_ids.card_id);
            assert!(uuid::Uuid::parse_str(resolution_id).is_ok());
            resolution_id.clone()
        }
        other => panic!("unexpected result: {other:?}"),
    };

    let expected_refs = EventRefs {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: None,
        card_id: Some(card_ids.card_id.clone()),
        session_id: Some(entity(103)),
    };
    let expected_payload = EventPayload::from_card_answered(&CardAnsweredPayload {
        card_id: card_ids.card_id.clone(),
        revision_id: card_ids.revision_id.clone(),
        action_id: "retry".to_string(),
        resolution_id: resolution_id.clone(),
        status: CardStatus::Answered,
    });
    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    assert_eq!(event.seq, 2);
    assert_eq!(event.event_type, EVENT_CARD_ANSWERED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, answered_at);
    assert_eq!(event.refs, expected_refs);
    assert_eq!(event.payload, expected_payload);
    assert_eq!(
        event
            .payload
            .fields
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["actionId", "cardId", "resolutionId", "revisionId", "status"]
    );
    assert!(
        !serde_json::to_string(&event.payload)
            .expect("payload json")
            .contains("retry_turn")
    );

    let card = store
        .card_by_id(&card_ids.card_id)
        .expect("read card")
        .expect("card present");
    assert_eq!(card.status, CardStatus::Answered);
    assert_eq!(card.answered_at_ms, Some(answered_at));
    assert_eq!(card.updated_at_ms, answered_at);
    assert_eq!(card.read_at_ms, None);

    let expected_resolution = CardResolution {
        resolution_id,
        card_id: card_ids.card_id.clone(),
        revision_id: card_ids.revision_id.clone(),
        action_id: "retry".to_string(),
        answers: Vec::new(),
        result: CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
            effect: retry_turn_effect(),
        }),
        created_at: "1970-01-01T00:00:02.000Z".to_string(),
    };
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution"),
        Some(expected_resolution.clone())
    );
    assert!(
        store
            .wakes_for_card(&card_ids.card_id)
            .expect("wakes")
            .is_empty()
    );
    assert_eq!(
        events_for_card(&store, &card_ids.card_id),
        vec![emitted.committed_events[0].clone(), event.clone()]
    );

    // Replay with the same command id and payload hash returns the stored
    // result without any new writes, events, receipt, or sequence advance.
    let replay = store
        .answer_card(answer_input(
            &command_id,
            payload_hash,
            &card_ids.card_id,
            "retry",
            Vec::new(),
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: retry_turn_effect(),
            }),
            5_000,
        ))
        .expect("replay");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(store.snapshot().expect("snapshot").seq, 2);
    assert_eq!(
        store.snapshot().expect("snapshot").cards,
        vec![card.clone()]
    );
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution"),
        Some(expected_resolution)
    );
    assert_eq!(table_count(&db, "command_receipts"), 1);
    assert_eq!(table_count(&db, "events"), 2);

    match store
        .prepare_answer_card(
            &command_id,
            payload_hash,
            &card_ids.card_id,
            "retry",
            &[],
            CardActionSource::HostChrome,
        )
        .expect("prepare replay")
    {
        AnswerCardPreparation::Replay(result) => assert_eq!(result, outcome.result),
        other => panic!("unexpected preparation: {other:?}"),
    }

    // Reusing the command id with a different payload hash conflicts.
    assert!(matches!(
        store.answer_card(answer_input(
            &command_id,
            "different-hash",
            &card_ids.card_id,
            "decline",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            5_001,
        )),
        Err(StoreError::Conflict)
    ));
    assert!(matches!(
        store.prepare_answer_card(
            &command_id,
            "different-hash",
            &card_ids.card_id,
            "decline",
            &[],
            CardActionSource::HostChrome,
        ),
        Err(StoreError::Conflict)
    ));

    // A different command id against the answered card reports the card as
    // not open.
    assert!(matches!(
        store.answer_card(answer_input(
            "cmd-new",
            "hash-new",
            &card_ids.card_id,
            "decline",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            5_002,
        )),
        Err(StoreError::CardNotOpen)
    ));
    assert!(matches!(
        store.prepare_answer_card(
            "cmd-new",
            "hash-new",
            &card_ids.card_id,
            "decline",
            &[],
            CardActionSource::HostChrome,
        ),
        Err(StoreError::CardNotOpen)
    ));
    assert_eq!(store.snapshot().expect("snapshot").seq, 2);
    assert_eq!(table_count(&db, "command_receipts"), 1);
    store.close_clean().expect("close clean");
}

#[test]
fn answer_mind_card_creates_pending_mind_wake_with_payload_and_refs() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let card_ids = ids(20, 21);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &agent_authoring(
                "Choose",
                Some(entity(201)),
                Some(entity(202)),
                None,
                Some(entity(203)),
            ),
            card_ids.clone(),
            1_000,
        )
        .expect("emit mind decision");

    let answers = vec![CardAnswer {
        name: "q1".to_string(),
        value: "Yes".to_string(),
    }];
    let outcome = store
        .answer_card(answer_input(
            "cmd-mind",
            "hash-mind",
            &card_ids.card_id,
            "approve",
            answers.clone(),
            CardResolutionResult::ReplyChoice,
            2_500,
        ))
        .expect("answer mind card");
    let resolution_id = match &outcome.result {
        CommandResult::CardAnswered(CardAnswered {
            card_id,
            resolution_id,
        }) => {
            assert_eq!(card_id, &card_ids.card_id);
            resolution_id.clone()
        }
        other => panic!("unexpected result: {other:?}"),
    };

    let expected_refs = EventRefs {
        project_id: Some(entity(201)),
        task_id: Some(entity(202)),
        drone_id: None,
        card_id: Some(card_ids.card_id.clone()),
        session_id: Some(entity(203)),
    };
    // Events are always actor Host even when the Card author is Mind.
    assert_eq!(
        outcome.committed_events[0].actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(outcome.committed_events[0].refs, expected_refs);

    let wakes = store
        .wakes_for_card(&card_ids.card_id)
        .expect("wakes for card");
    assert_eq!(wakes.len(), 1);
    let wake = &wakes[0];
    assert!(uuid::Uuid::parse_str(&wake.id).is_ok());
    assert_eq!(wake.recipient, WakeRecipient::Mind);
    assert_eq!(wake.kind, WakeKind::CardAnswered);
    assert_eq!(wake.refs, expected_refs);
    assert_eq!(wake.status, WakeStatus::Pending);
    assert_eq!(wake.batch_id, None);
    assert_eq!(wake.created_at, "1970-01-01T00:00:02.500Z");
    assert_eq!(wake.delivered_at, None);
    assert_eq!(wake.acknowledged_at, None);
    assert_eq!(
        wake.payload,
        WakePayload::CardAnswered(CardAnsweredWakePayload {
            card_id: card_ids.card_id.clone(),
            revision_id: card_ids.revision_id.clone(),
            action_id: "approve".to_string(),
            resolution_id: resolution_id.clone(),
            answers: answers.clone(),
            result: CardResolutionResult::ReplyChoice,
        })
    );

    let resolution = store
        .card_resolution(&card_ids.card_id)
        .expect("resolution")
        .expect("present");
    assert_eq!(resolution.answers, answers);
    assert_eq!(resolution.result, CardResolutionResult::ReplyChoice);

    // Replay writes no second wake or event.
    let replay = store
        .answer_card(answer_input(
            "cmd-mind",
            "hash-mind",
            &card_ids.card_id,
            "approve",
            answers,
            CardResolutionResult::ReplyChoice,
            9_000,
        ))
        .expect("replay");
    assert!(replay.committed_events.is_empty());
    assert_eq!(replay.result, outcome.result);
    assert_eq!(
        store
            .wakes_for_card(&card_ids.card_id)
            .expect("wakes after replay"),
        wakes
    );
    assert_eq!(store.snapshot().expect("snapshot").seq, 2);
    store.close_clean().expect("close clean");
}

#[test]
fn answer_drone_card_wakes_drone_and_missing_drone_ref_rolls_back_corrupt() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let task_id = entity(302);
    let drone_id = entity(303);
    let card_ids = ids(30, 31);
    store
        .emit_card(
            &CardAuthorScope::Drone {
                task_id: task_id.clone(),
                drone_id: drone_id.clone(),
            },
            &agent_authoring(
                "Drone question",
                Some(entity(301)),
                Some(task_id.clone()),
                Some(drone_id.clone()),
                Some(entity(304)),
            ),
            card_ids.clone(),
            1_000,
        )
        .expect("emit drone card");

    let outcome = store
        .answer_card(answer_input(
            "cmd-drone",
            "hash-drone",
            &card_ids.card_id,
            "decline",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            2_000,
        ))
        .expect("answer drone card");
    let resolution_id = match &outcome.result {
        CommandResult::CardAnswered(CardAnswered { resolution_id, .. }) => resolution_id.clone(),
        other => panic!("unexpected result: {other:?}"),
    };
    let expected_refs = EventRefs {
        project_id: Some(entity(301)),
        task_id: Some(task_id),
        drone_id: Some(drone_id.clone()),
        card_id: Some(card_ids.card_id.clone()),
        session_id: Some(entity(304)),
    };
    let wakes = store.wakes_for_card(&card_ids.card_id).expect("wakes");
    assert_eq!(wakes.len(), 1);
    assert_eq!(
        wakes[0],
        Wake {
            id: wakes[0].id.clone(),
            recipient: WakeRecipient::Drone,
            kind: WakeKind::CardAnswered,
            payload: WakePayload::CardAnswered(CardAnsweredWakePayload {
                card_id: card_ids.card_id.clone(),
                revision_id: card_ids.revision_id.clone(),
                action_id: "decline".to_string(),
                resolution_id,
                answers: Vec::new(),
                result: CardResolutionResult::ReplyChoice,
            }),
            refs: expected_refs,
            status: WakeStatus::Pending,
            batch_id: None,
            created_at: "1970-01-01T00:00:02.000Z".to_string(),
            delivered_at: None,
            acknowledged_at: None,
        }
    );

    // A corrupt drone-authored card without a drone_id must fail closed with
    // Corrupt and roll back every write in the answer transaction.
    let store2_dir = tempdir().expect("tempdir2");
    let db2 = store2_dir.path().join("hub.db");
    let store2 = Store::open(&db2).expect("open store2");
    store2.close_clean().expect("close clean store2");
    let conn = Connection::open(&db2).expect("admin open");
    conn.execute(
        "INSERT INTO cards (id, project_id, task_id, drone_id, session_id, author, title, status, \
         current_revision_id, actions_json, read_at, answered_at, withdrawn_at, created_at, \
         updated_at) VALUES (?1, NULL, NULL, NULL, NULL, 'drone', 'Corrupt drone', 'open', \
         ?2, '[{\"id\":\"approve\",\"label\":\"Approve\",\"default\":true}, \
         {\"id\":\"decline\",\"label\":\"Decline\",\"default\":false}]', NULL, NULL, NULL, \
         1000, 1000)",
        params![entity(40), entity(41)],
    )
    .expect("insert corrupt drone card");
    conn.execute(
        "INSERT INTO card_revisions (revision_id, card_id, body, sha256, revision_number, \
         created_at) VALUES (?1, ?2, 'body', ?3, 1, 1000)",
        params![entity(41), entity(40), "a".repeat(64)],
    )
    .expect("insert corrupt drone revision");
    drop(conn);

    let store2 = Store::open(&db2).expect("reopen store2");
    let before = store2.snapshot().expect("snapshot before");
    let error = store2
        .answer_card(answer_input(
            "cmd-corrupt",
            "hash-corrupt",
            &entity(40),
            "approve",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            3_000,
        ))
        .expect_err("corrupt drone card refused");
    assert!(matches!(error, StoreError::Corrupt));
    let after = store2.snapshot().expect("snapshot after");
    assert_eq!(after.seq, before.seq);
    assert_eq!(after.cards, before.cards);
    assert_eq!(
        store2
            .card_by_id(&entity(40))
            .expect("card")
            .expect("present")
            .status,
        CardStatus::Open
    );
    assert_eq!(
        store2.card_resolution(&entity(40)).expect("resolution"),
        None
    );
    assert!(
        store2
            .wakes_for_card(&entity(40))
            .expect("wakes")
            .is_empty()
    );
    assert_eq!(table_count(&db2, "events"), 0);
    assert_eq!(table_count(&db2, "command_receipts"), 0);
    store2.close_clean().expect("close clean store2");
    store.close_clean().expect("close store");
}

#[test]
fn answer_refusals_write_nothing() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let host_ids = ids(50, 51);
    let host = store
        .emit_card(
            &CardAuthorScope::Host,
            &host_effect_authoring("Host decision"),
            host_ids.clone(),
            1_000,
        )
        .expect("emit host card");
    let note_ids = ids(52, 53);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &note_authoring("Mind note"),
            note_ids.clone(),
            1_100,
        )
        .expect("emit note");
    let agent_ids = ids(54, 55);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &agent_authoring("Mind decision", None, None, None, None),
            agent_ids.clone(),
            1_200,
        )
        .expect("emit mind decision");
    let withdrawn_ids = ids(56, 57);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &agent_authoring("Withdrawn", None, None, None, None),
            withdrawn_ids.clone(),
            1_300,
        )
        .expect("emit withdrawn target");
    let admin = Connection::open(&db).expect("admin open");
    admin
        .execute(
            "UPDATE cards SET status = 'withdrawn', withdrawn_at = 1400, updated_at = 1400 \
             WHERE id = ?1",
            params![withdrawn_ids.card_id],
        )
        .expect("withdraw card");
    let agent_effect_card = entity(58);
    let agent_effect_actions = serde_json::to_string(&serde_json::json!([{
        "id": "retry",
        "label": "Retry",
        "default": true,
        "effect": {
            "type": "retry_turn",
            "content": {"cutoffId": entity(900)},
        },
    }]))
    .expect("serialize agent effect actions");
    admin
        .execute(
            "INSERT INTO cards (id, project_id, task_id, drone_id, session_id, author, title, \
             status, current_revision_id, actions_json, read_at, answered_at, withdrawn_at, \
             created_at, updated_at) VALUES (?1, NULL, NULL, NULL, NULL, 'mind', 'Agent effect', \
             'open', ?2, ?3, NULL, NULL, NULL, 1000, 1000)",
            params![agent_effect_card, entity(59), agent_effect_actions],
        )
        .expect("insert agent effect card");
    drop(admin);

    let expected_events = store
        .events(&EventsQuery {
            limit: 100,
            ..Default::default()
        })
        .expect("baseline events");
    let expected_seq = store.snapshot().expect("snapshot").seq;
    let expected_cards = store.snapshot().expect("snapshot").cards;

    let assert_unchanged = |store: &Store| {
        assert_eq!(store.snapshot().expect("snapshot").seq, expected_seq);
        assert_eq!(store.snapshot().expect("snapshot").cards, expected_cards);
        assert_eq!(
            store
                .events(&EventsQuery {
                    limit: 100,
                    ..Default::default()
                })
                .expect("events"),
            expected_events
        );
        assert_eq!(store.card_resolution(&host_ids.card_id).expect("res"), None);
        assert_eq!(store.card_resolution(&note_ids.card_id).expect("res"), None);
        assert_eq!(
            store.card_resolution(&agent_ids.card_id).expect("res"),
            None
        );
        assert!(
            store
                .wakes_for_card(&host_ids.card_id)
                .expect("wakes")
                .is_empty()
        );
        assert!(
            store
                .wakes_for_card(&note_ids.card_id)
                .expect("wakes")
                .is_empty()
        );
        assert!(
            store
                .wakes_for_card(&agent_ids.card_id)
                .expect("wakes")
                .is_empty()
        );
        assert_eq!(table_count(&db, "command_receipts"), 0);
    };

    let assert_invalid =
        |store: &Store, input: AnswerCardInput, expected: CardResolutionError| match store
            .answer_card(input)
        {
            Err(StoreError::InvalidInput(message)) => assert_eq!(message, expected.message()),
            other => panic!("unexpected answer result: {other:?}"),
        };

    // Notes cannot be answered.
    assert_invalid(
        &store,
        answer_input(
            "cmd-note",
            "hash",
            &note_ids.card_id,
            "approve",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            2_000,
        ),
        CardResolutionError::NoteNotAnswerable,
    );
    assert_unchanged(&store);
    match store.prepare_answer_card(
        "cmd-note",
        "hash",
        &note_ids.card_id,
        "approve",
        &[],
        CardActionSource::HostChrome,
    ) {
        Err(StoreError::InvalidInput(message)) => {
            assert_eq!(message, CardResolutionError::NoteNotAnswerable.message())
        }
        other => panic!("unexpected prepare: {other:?}"),
    }

    // Unknown action ids are refused.
    assert_invalid(
        &store,
        answer_input(
            "cmd-unknown",
            "hash",
            &agent_ids.card_id,
            "missing",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            2_001,
        ),
        CardResolutionError::ActionNotFound,
    );
    assert_unchanged(&store);

    // Empty action ids are refused.
    assert_invalid(
        &store,
        answer_input(
            "cmd-empty-action",
            "hash",
            &agent_ids.card_id,
            "",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            2_002,
        ),
        CardResolutionError::EmptyActionId,
    );
    assert_unchanged(&store);

    // Frame-sourced effect actions are refused.
    let mut frame_input = answer_input(
        "cmd-frame",
        "hash",
        &host_ids.card_id,
        "retry",
        Vec::new(),
        CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
            effect: retry_turn_effect(),
        }),
        2_003,
    );
    frame_input.source = CardActionSource::Frame;
    assert_invalid(
        &store,
        frame_input,
        CardResolutionError::EffectActionFromFrame,
    );
    assert_unchanged(&store);

    // Answer validation failures are refused.
    assert_invalid(
        &store,
        answer_input(
            "cmd-bad-answer",
            "hash",
            &agent_ids.card_id,
            "approve",
            vec![CardAnswer {
                name: String::new(),
                value: "v".to_string(),
            }],
            CardResolutionResult::ReplyChoice,
            2_004,
        ),
        CardResolutionError::AnswerNameEmpty,
    );
    assert_unchanged(&store);

    // Resolution result must match the planned action effect.
    assert_invalid(
        &store,
        answer_input(
            "cmd-mismatch-reply",
            "hash",
            &agent_ids.card_id,
            "approve",
            Vec::new(),
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: retry_turn_effect(),
            }),
            2_005,
        ),
        CardResolutionError::EffectResultMismatch,
    );
    assert_unchanged(&store);
    assert_invalid(
        &store,
        answer_input(
            "cmd-mismatch-effect",
            "hash",
            &host_ids.card_id,
            "retry",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            2_006,
        ),
        CardResolutionError::EffectResultMismatch,
    );
    assert_unchanged(&store);
    assert_invalid(
        &store,
        answer_input(
            "cmd-empty-failure",
            "hash",
            &host_ids.card_id,
            "retry",
            Vec::new(),
            CardResolutionResult::EffectFailed(CardEffectFailure {
                effect: retry_turn_effect(),
                message: String::new(),
            }),
            2_007,
        ),
        CardResolutionError::InvalidEffectFailureMessage,
    );
    assert_unchanged(&store);

    // Agent-authored cards refuse effect-bearing actions even if a corrupt
    // database row declares one.
    assert_invalid(
        &store,
        answer_input(
            "cmd-agent-effect",
            "hash",
            &agent_effect_card,
            "retry",
            Vec::new(),
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: retry_turn_effect(),
            }),
            2_008,
        ),
        CardResolutionError::EffectNotAllowedForAuthor,
    );
    // That direct insert emitted no events/receipts, but snapshot now has the
    // extra card; verify answer-specific rows are still absent.
    assert_eq!(
        store.card_resolution(&agent_effect_card).expect("res"),
        None
    );
    assert!(
        store
            .wakes_for_card(&agent_effect_card)
            .expect("wakes")
            .is_empty()
    );
    assert_eq!(table_count(&db, "command_receipts"), 0);

    // Withdrawn cards report the card as not open.
    assert!(matches!(
        store.answer_card(answer_input(
            "cmd-withdrawn",
            "hash",
            &withdrawn_ids.card_id,
            "approve",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            2_009,
        )),
        Err(StoreError::CardNotOpen)
    ));
    assert_unchanged(&store);

    // Missing cards are NotFound for both prepare and answer.
    assert!(matches!(
        store.prepare_answer_card(
            "cmd-missing",
            "hash",
            &entity(999),
            "approve",
            &[],
            CardActionSource::HostChrome,
        ),
        Err(StoreError::NotFound)
    ));
    assert_eq!(StoreError::NotFound.to_string(), "not found");
    assert!(matches!(
        store.answer_card(answer_input(
            "cmd-missing",
            "hash",
            &entity(999),
            "approve",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            2_010,
        )),
        Err(StoreError::NotFound)
    ));
    assert_unchanged(&store);

    // Malformed command inputs are refused before any transaction.
    assert!(matches!(
        store.answer_card(answer_input(
            "",
            "hash",
            &host_ids.card_id,
            "decline",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            2_011,
        )),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.answer_card(answer_input(
            "cmd-empty-hash",
            "",
            &host_ids.card_id,
            "decline",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            2_011,
        )),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.answer_card(answer_input(
            "cmd-negative",
            "hash",
            &host_ids.card_id,
            "decline",
            Vec::new(),
            CardResolutionResult::ReplyChoice,
            -1,
        )),
        Err(StoreError::InvalidInput(_))
    ));
    assert_unchanged(&store);

    // Host card itself was never answered by any refusal above.
    assert_eq!(
        store
            .card_by_id(&host_ids.card_id)
            .expect("host card")
            .expect("present")
            .status,
        CardStatus::Open
    );
    let _ = host;
    store.close_clean().expect("close clean");
}

#[test]
fn failed_effect_result_is_stored_once_immutable_and_replay_returns_no_new_result() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let card_ids = ids(60, 61);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &host_effect_authoring("Retry provider"),
            card_ids.clone(),
            1_000,
        )
        .expect("emit host card");

    let failure = CardResolutionResult::EffectFailed(CardEffectFailure {
        effect: retry_turn_effect(),
        message: "provider is not configured".to_string(),
    });
    let outcome = store
        .answer_card(answer_input(
            "cmd-fail",
            "hash-fail",
            &card_ids.card_id,
            "retry",
            Vec::new(),
            failure.clone(),
            2_000,
        ))
        .expect("answer with failed effect");
    let resolution_id = match &outcome.result {
        CommandResult::CardAnswered(CardAnswered { resolution_id, .. }) => resolution_id.clone(),
        other => panic!("unexpected result: {other:?}"),
    };
    let resolution = store
        .card_resolution(&card_ids.card_id)
        .expect("resolution")
        .expect("present");
    assert_eq!(resolution.result, failure);
    assert!(
        store
            .wakes_for_card(&card_ids.card_id)
            .expect("wakes")
            .is_empty()
    );

    // Replay returns only the stored command result and commits nothing new.
    let before_seq = store.snapshot().expect("snapshot").seq;
    let replay = store
        .answer_card(answer_input(
            "cmd-fail",
            "hash-fail",
            &card_ids.card_id,
            "retry",
            Vec::new(),
            CardResolutionResult::EffectSucceeded(CardEffectSucceeded {
                effect: retry_turn_effect(),
            }),
            9_999,
        ))
        .expect("replay returns stored result");
    assert_eq!(
        replay.result,
        CommandResult::CardAnswered(CardAnswered {
            card_id: card_ids.card_id.clone(),
            resolution_id: resolution_id.clone(),
        })
    );
    assert!(replay.committed_events.is_empty());
    assert_eq!(store.snapshot().expect("snapshot").seq, before_seq);
    assert_eq!(table_count(&db, "events"), 2);
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution")
            .expect("present")
            .result,
        failure
    );

    // Resolution rows are immutable.
    let admin = Connection::open(&db).expect("admin open");
    assert!(
        admin
            .execute(
                "UPDATE card_resolutions SET action_id = 'decline' WHERE card_id = ?1",
                params![card_ids.card_id],
            )
            .is_err()
    );
    assert!(
        admin
            .execute(
                "DELETE FROM card_resolutions WHERE card_id = ?1",
                params![card_ids.card_id],
            )
            .is_err()
    );
    drop(admin);
    store.close_clean().expect("close clean");
}

#[test]
fn forced_mid_transaction_failure_rolls_back_every_answer_write() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let card_ids = ids(70, 71);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &agent_authoring("Mind question", None, None, None, None),
            card_ids.clone(),
            1_000,
        )
        .expect("emit mind card");
    let before_card = store
        .card_by_id(&card_ids.card_id)
        .expect("card")
        .expect("present");
    let before_seq = store.snapshot().expect("snapshot").seq;

    let admin = Connection::open(&db).expect("admin open");
    admin
        .execute_batch(
            "PRAGMA busy_timeout = 5000;
             CREATE TRIGGER fail_card_answered_wake
             BEFORE INSERT ON wakes
             WHEN NEW.kind = 'card_answered'
             BEGIN
                 SELECT RAISE(ABORT, 'forced wake failure');
             END;",
        )
        .expect("install failure trigger");

    let input = answer_input(
        "cmd-rollback",
        "hash-rollback",
        &card_ids.card_id,
        "approve",
        Vec::new(),
        CardResolutionResult::ReplyChoice,
        2_000,
    );
    let error = store
        .answer_card(input.clone())
        .expect_err("forced failure");
    assert!(matches!(
        error,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));

    assert_eq!(store.snapshot().expect("snapshot").seq, before_seq);
    assert_eq!(
        store
            .card_by_id(&card_ids.card_id)
            .expect("card")
            .expect("present"),
        before_card
    );
    assert_eq!(
        store
            .card_resolution(&card_ids.card_id)
            .expect("resolution"),
        None
    );
    assert!(
        store
            .wakes_for_card(&card_ids.card_id)
            .expect("wakes")
            .is_empty()
    );
    assert_eq!(table_count(&db, "events"), 1);
    assert_eq!(table_count(&db, "command_receipts"), 0);
    assert_eq!(table_count(&db, "card_resolutions"), 0);
    assert_eq!(table_count(&db, "wakes"), 0);

    admin
        .execute_batch("DROP TRIGGER fail_card_answered_wake;")
        .expect("drop trigger");
    drop(admin);

    // The same command succeeds after the forced failure is removed and
    // continues the untouched event sequence.
    let outcome = store.answer_card(input).expect("answer after rollback");
    assert_eq!(outcome.committed_events.len(), 1);
    assert_eq!(outcome.committed_events[0].seq, before_seq + 1);
    assert_eq!(store.snapshot().expect("snapshot").seq, before_seq + 1);
    assert_eq!(table_count(&db, "card_resolutions"), 1);
    assert_eq!(table_count(&db, "wakes"), 1);
    assert_eq!(table_count(&db, "command_receipts"), 1);
    store.close_clean().expect("close clean");
}

struct RawCard<'a> {
    id: &'a str,
    author: &'a str,
    status: &'a str,
    revision_id: &'a str,
    actions_json: &'a str,
    read_at: Option<i64>,
    answered_at: Option<i64>,
    updated_at: i64,
}

fn insert_raw_card(conn: &Connection, card: RawCard<'_>) {
    conn.execute(
        "INSERT INTO cards (id, project_id, task_id, drone_id, session_id, author, title, status, \
         current_revision_id, actions_json, read_at, answered_at, withdrawn_at, created_at, \
         updated_at) VALUES (?1, NULL, NULL, NULL, NULL, ?2, 'Raw card', ?3, ?4, ?5, ?6, ?7, \
         NULL, 100, ?8)",
        params![
            card.id,
            card.author,
            card.status,
            card.revision_id,
            card.actions_json,
            card.read_at,
            card.answered_at,
            card.updated_at
        ],
    )
    .expect("insert raw card");
}

fn insert_raw_revision(conn: &Connection, revision_id: &str, card_id: &str) {
    conn.execute(
        "INSERT INTO card_revisions (revision_id, card_id, body, sha256, revision_number, \
         created_at) VALUES (?1, ?2, 'body', ?3, 1, 100)",
        params![revision_id, card_id, "a".repeat(64)],
    )
    .expect("insert raw revision");
}

struct RawResolution<'a> {
    resolution_id: &'a str,
    card_id: &'a str,
    revision_id: &'a str,
    action_id: &'a str,
    answers_json: &'a str,
    result_json: &'a str,
    created_at: i64,
}

fn insert_raw_resolution(
    conn: &Connection,
    resolution: RawResolution<'_>,
) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO card_resolutions (resolution_id, card_id, revision_id, action_id, \
         answers_json, result_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            resolution.resolution_id,
            resolution.card_id,
            resolution.revision_id,
            resolution.action_id,
            resolution.answers_json,
            resolution.result_json,
            resolution.created_at
        ],
    )
}

struct RawWake<'a> {
    id: &'a str,
    recipient: &'a str,
    kind: &'a str,
    payload_json: &'a str,
    drone_id: Option<&'a str>,
    status: &'a str,
    created_at: i64,
    delivered_at: Option<i64>,
    acknowledged_at: Option<i64>,
}

fn insert_raw_wake(conn: &Connection, wake: RawWake<'_>) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO wakes (id, recipient, kind, payload_json, project_id, task_id, drone_id, \
         card_id, session_id, status, batch_id, created_at, delivered_at, acknowledged_at) \
         VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5, NULL, NULL, ?6, NULL, ?7, ?8, ?9)",
        params![
            wake.id,
            wake.recipient,
            wake.kind,
            wake.payload_json,
            wake.drone_id,
            wake.status,
            wake.created_at,
            wake.delivered_at,
            wake.acknowledged_at
        ],
    )
}

#[test]
fn schema_v6_rejects_revision_and_resolution_inserts_for_terminal_cards() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("foreign keys");

    for (card_id, revision_id) in [
        ("answered-insert-card", "rev-answered-insert"),
        ("withdrawn-insert-card", "rev-withdrawn-insert"),
        ("open-insert-card", "rev-open-insert"),
    ] {
        insert_raw_card(
            &conn,
            RawCard {
                id: card_id,
                author: "host",
                status: "open",
                revision_id,
                actions_json: "[{\"id\":\"a\",\"label\":\"A\",\"default\":true}]",
                read_at: None,
                answered_at: None,
                updated_at: 100,
            },
        );
        insert_raw_revision(&conn, revision_id, card_id);
    }

    conn.execute(
        "UPDATE cards SET status = 'answered', answered_at = 150, updated_at = 150 \
         WHERE id = 'answered-insert-card'",
        [],
    )
    .expect("mark answered");
    conn.execute(
        "UPDATE cards SET status = 'withdrawn', withdrawn_at = 150, updated_at = 150 \
         WHERE id = 'withdrawn-insert-card'",
        [],
    )
    .expect("mark withdrawn");

    for (card_id, revision_id, existing_revision_id) in [
        (
            "answered-insert-card",
            "rev-answered-insert-2",
            "rev-answered-insert",
        ),
        (
            "withdrawn-insert-card",
            "rev-withdrawn-insert-2",
            "rev-withdrawn-insert",
        ),
    ] {
        let revision_error = conn
            .execute(
                "INSERT INTO card_revisions (revision_id, card_id, body, sha256, \
                 revision_number, created_at) VALUES (?1, ?2, 'body', ?3, 2, 150)",
                params![revision_id, card_id, "a".repeat(64)],
            )
            .expect_err("terminal card revision insert must be rejected");
        assert!(
            revision_error
                .to_string()
                .contains("answered or withdrawn cards cannot receive revisions"),
            "unexpected revision error: {revision_error}"
        );

        let resolution_id = format!("res-{card_id}");
        let resolution_error = insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: &resolution_id,
                card_id,
                revision_id: existing_revision_id,
                action_id: "a",
                answers_json: "[]",
                result_json: "{\"type\":\"reply_choice\"}",
                created_at: 150,
            },
        )
        .expect_err("terminal card resolution insert must be rejected");
        assert!(
            resolution_error
                .to_string()
                .contains("answered or withdrawn cards cannot receive resolutions"),
            "unexpected resolution error: {resolution_error}"
        );
    }

    // Open cards keep accepting new revisions and resolutions.
    assert!(
        conn.execute(
            "INSERT INTO card_revisions (revision_id, card_id, body, sha256, \
             revision_number, created_at) VALUES ('rev-open-insert-2', 'open-insert-card', \
             'body', ?1, 2, 150)",
            params!["a".repeat(64)],
        )
        .is_ok()
    );
    assert!(
        insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: "res-open-insert",
                card_id: "open-insert-card",
                revision_id: "rev-open-insert",
                action_id: "a",
                answers_json: "[]",
                result_json: "{\"type\":\"reply_choice\"}",
                created_at: 150,
            },
        )
        .is_ok()
    );

    // Existing terminal update freeze remains, with read_at still mutable.
    assert!(
        conn.execute(
            "UPDATE cards SET title = 'Changed' WHERE id = 'answered-insert-card'",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET status = 'open' WHERE id = 'withdrawn-insert-card'",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET read_at = 200 WHERE id = 'answered-insert-card'",
            [],
        )
        .is_ok()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET read_at = 200 WHERE id = 'withdrawn-insert-card'",
            [],
        )
        .is_ok()
    );
    drop(conn);
}

#[test]
fn schema_v6_enforces_resolution_wake_constraints_triggers_and_card_freeze() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("foreign keys");

    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));

    for trigger in [
        "card_resolutions_no_update",
        "card_resolutions_no_delete",
        "cards_terminal_freeze",
        "card_revisions_terminal_insert_freeze",
        "card_resolutions_terminal_insert_freeze",
    ] {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name = ?1",
                params![trigger],
                |row| row.get(0),
            )
            .expect("trigger lookup");
        assert_eq!(count, 1, "missing trigger {trigger}");
    }

    insert_raw_card(
        &conn,
        RawCard {
            id: "card-1",
            author: "host",
            status: "open",
            revision_id: "rev-1",
            actions_json: "[{\"id\":\"a\",\"label\":\"A\",\"default\":true}]",
            read_at: None,
            answered_at: None,
            updated_at: 100,
        },
    );
    insert_raw_revision(&conn, "rev-1", "card-1");
    insert_raw_card(
        &conn,
        RawCard {
            id: "card-2",
            author: "host",
            status: "open",
            revision_id: "rev-2",
            actions_json: "[{\"id\":\"a\",\"label\":\"A\",\"default\":true}]",
            read_at: None,
            answered_at: None,
            updated_at: 100,
        },
    );
    insert_raw_revision(&conn, "rev-2", "card-2");

    let result_json = "{\"type\":\"reply_choice\"}";
    assert!(
        insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: "res-1",
                card_id: "card-1",
                revision_id: "rev-1",
                action_id: "a",
                answers_json: "[]",
                result_json,
                created_at: 150,
            },
        )
        .is_ok()
    );
    // One resolution per card.
    assert!(
        insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: "res-dup-card",
                card_id: "card-1",
                revision_id: "rev-1",
                action_id: "a",
                answers_json: "[]",
                result_json,
                created_at: 150,
            },
        )
        .is_err()
    );
    // Primary key uniqueness.
    assert!(
        insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: "res-1",
                card_id: "card-2",
                revision_id: "rev-2",
                action_id: "a",
                answers_json: "[]",
                result_json,
                created_at: 150,
            },
        )
        .is_err()
    );
    // Constraint checks.
    assert!(
        insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: "res-bad-action",
                card_id: "card-2",
                revision_id: "rev-2",
                action_id: "",
                answers_json: "[]",
                result_json,
                created_at: 150,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: "res-bad-answers-type",
                card_id: "card-2",
                revision_id: "rev-2",
                action_id: "a",
                answers_json: "{}",
                result_json,
                created_at: 150,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: "res-bad-answers-json",
                card_id: "card-2",
                revision_id: "rev-2",
                action_id: "a",
                answers_json: "not-json",
                result_json,
                created_at: 150,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: "res-bad-result-type",
                card_id: "card-2",
                revision_id: "rev-2",
                action_id: "a",
                answers_json: "[]",
                result_json: "[]",
                created_at: 150,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: "res-bad-time",
                card_id: "card-2",
                revision_id: "rev-2",
                action_id: "a",
                answers_json: "[]",
                result_json,
                created_at: -1,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: "res-missing-card",
                card_id: "missing-card",
                revision_id: "rev-2",
                action_id: "a",
                answers_json: "[]",
                result_json,
                created_at: 150,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_resolution(
            &conn,
            RawResolution {
                resolution_id: "res-missing-rev",
                card_id: "card-2",
                revision_id: "missing-rev",
                action_id: "a",
                answers_json: "[]",
                result_json,
                created_at: 150,
            },
        )
        .is_err()
    );
    // Immutability triggers.
    assert!(
        conn.execute(
            "UPDATE card_resolutions SET action_id = 'changed' WHERE resolution_id = 'res-1'",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "DELETE FROM card_resolutions WHERE resolution_id = 'res-1'",
            [],
        )
        .is_err()
    );

    let wake_payload = "{\"type\":\"card_answered\",\"content\":{}}";
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-1",
                recipient: "mind",
                kind: "card_answered",
                payload_json: wake_payload,
                drone_id: None,
                status: "pending",
                created_at: 150,
                delivered_at: None,
                acknowledged_at: None,
            },
        )
        .is_ok()
    );
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-2",
                recipient: "drone",
                kind: "card_answered",
                payload_json: wake_payload,
                drone_id: Some("drone-1"),
                status: "delivered",
                created_at: 150,
                delivered_at: Some(160),
                acknowledged_at: None,
            },
        )
        .is_ok()
    );
    // Drone recipients require a drone id.
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-drone-missing",
                recipient: "drone",
                kind: "card_answered",
                payload_json: wake_payload,
                drone_id: None,
                status: "pending",
                created_at: 150,
                delivered_at: None,
                acknowledged_at: None,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-drone-empty",
                recipient: "drone",
                kind: "card_answered",
                payload_json: wake_payload,
                drone_id: Some(""),
                status: "pending",
                created_at: 150,
                delivered_at: None,
                acknowledged_at: None,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-bad-recipient",
                recipient: "host",
                kind: "card_answered",
                payload_json: wake_payload,
                drone_id: None,
                status: "pending",
                created_at: 150,
                delivered_at: None,
                acknowledged_at: None,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-empty-kind",
                recipient: "mind",
                kind: "",
                payload_json: wake_payload,
                drone_id: None,
                status: "pending",
                created_at: 150,
                delivered_at: None,
                acknowledged_at: None,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-bad-payload-type",
                recipient: "mind",
                kind: "card_answered",
                payload_json: "[]",
                drone_id: None,
                status: "pending",
                created_at: 150,
                delivered_at: None,
                acknowledged_at: None,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-bad-payload-json",
                recipient: "mind",
                kind: "card_answered",
                payload_json: "not-json",
                drone_id: None,
                status: "pending",
                created_at: 150,
                delivered_at: None,
                acknowledged_at: None,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-bad-status",
                recipient: "mind",
                kind: "card_answered",
                payload_json: wake_payload,
                drone_id: None,
                status: "running",
                created_at: 150,
                delivered_at: None,
                acknowledged_at: None,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-bad-time",
                recipient: "mind",
                kind: "card_answered",
                payload_json: wake_payload,
                drone_id: None,
                status: "pending",
                created_at: -1,
                delivered_at: None,
                acknowledged_at: None,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-bad-delivered",
                recipient: "mind",
                kind: "card_answered",
                payload_json: wake_payload,
                drone_id: None,
                status: "pending",
                created_at: 150,
                delivered_at: Some(-1),
                acknowledged_at: None,
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "wake-bad-acked",
                recipient: "mind",
                kind: "card_answered",
                payload_json: wake_payload,
                drone_id: None,
                status: "pending",
                created_at: 150,
                delivered_at: None,
                acknowledged_at: Some(-1),
            },
        )
        .is_err()
    );
    assert!(
        insert_raw_wake(
            &conn,
            RawWake {
                id: "",
                recipient: "mind",
                kind: "card_answered",
                payload_json: wake_payload,
                drone_id: None,
                status: "pending",
                created_at: 150,
                delivered_at: None,
                acknowledged_at: None,
            },
        )
        .is_err()
    );

    // Terminal cards freeze their content and lifecycle, but read_at stays
    // mutable.
    insert_raw_card(
        &conn,
        RawCard {
            id: "answered-card",
            author: "host",
            status: "answered",
            revision_id: "rev-answered",
            actions_json: "[{\"id\":\"a\",\"label\":\"A\",\"default\":true}]",
            read_at: None,
            answered_at: Some(110),
            updated_at: 110,
        },
    );
    insert_raw_card(
        &conn,
        RawCard {
            id: "withdrawn-card",
            author: "host",
            status: "withdrawn",
            revision_id: "rev-withdrawn",
            actions_json: "[{\"id\":\"a\",\"label\":\"A\",\"default\":true}]",
            read_at: None,
            answered_at: None,
            updated_at: 110,
        },
    );
    assert!(
        conn.execute(
            "UPDATE cards SET title = 'Changed' WHERE id = 'answered-card'",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET status = 'open' WHERE id = 'answered-card'",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET actions_json = '[]' WHERE id = 'withdrawn-card'",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET updated_at = 500 WHERE id = 'withdrawn-card'",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET evidence_json = '{\"whatChanged\":\"changed\"}' \
             WHERE id = 'answered-card'",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET evidence_json = '{\"whatChanged\":\"changed\"}' \
             WHERE id = 'withdrawn-card'",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET evidence_json = '{}' WHERE id = 'card-1'",
            [],
        )
        .is_ok()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET read_at = 200 WHERE id = 'answered-card'",
            [],
        )
        .is_ok()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET read_at = 200 WHERE id = 'withdrawn-card'",
            [],
        )
        .is_ok()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET title = 'Open mutable' WHERE id = 'card-1'",
            [],
        )
        .is_ok()
    );
    drop(conn);
}

#[test]
fn upgrades_version_4_database_to_version_6() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    {
        let conn = Connection::open(&db).expect("direct open");
        conn.execute_batch(include_str!("../migrations/0001_baseline.sql"))
            .expect("baseline migration");
        conn.execute_batch(include_str!("../migrations/0002_cards.sql"))
            .expect("cards migration");
        conn.execute_batch(include_str!("../migrations/0003_cards_resolution.sql"))
            .expect("resolution migration");
        conn.execute_batch(include_str!("../migrations/0004_card_freeze.sql"))
            .expect("freeze migration");
        conn.execute_batch("PRAGMA user_version = 4;")
            .expect("set version");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('record_id', 'test-record')",
            [],
        )
        .expect("meta");
        conn.execute(
            "INSERT INTO cards (id, project_id, task_id, drone_id, session_id, author, title, \
             status, current_revision_id, actions_json, read_at, answered_at, withdrawn_at, \
             created_at, updated_at) VALUES ('card-open', NULL, NULL, NULL, NULL, 'host', \
             'Open existing', 'open', 'rev-open', '[]', NULL, NULL, NULL, 100, 100)",
            [],
        )
        .expect("existing open card");
        conn.execute(
            "INSERT INTO card_revisions (revision_id, card_id, body, sha256, revision_number, \
             created_at) VALUES ('rev-open', 'card-open', 'body-open', ?1, 1, 100)",
            params!["a".repeat(64)],
        )
        .expect("existing open revision");
        conn.execute(
            "INSERT INTO cards (id, project_id, task_id, drone_id, session_id, author, title, \
             status, current_revision_id, actions_json, read_at, answered_at, withdrawn_at, \
             created_at, updated_at) VALUES ('card-answered', NULL, NULL, NULL, NULL, 'host', \
             'Answered existing', 'open', 'rev-answered', \
             '[{\"id\":\"a\",\"label\":\"A\",\"default\":true}]', NULL, NULL, NULL, 100, 100)",
            [],
        )
        .expect("existing answered card");
        conn.execute(
            "INSERT INTO card_revisions (revision_id, card_id, body, sha256, revision_number, \
             created_at) VALUES ('rev-answered', 'card-answered', 'body-answered', ?1, 1, 100)",
            params!["b".repeat(64)],
        )
        .expect("existing answered revision");
        conn.execute(
            "UPDATE cards SET status = 'answered', answered_at = 120, updated_at = 120 \
             WHERE id = 'card-answered'",
            [],
        )
        .expect("mark existing card answered");
    }

    let store = Store::open(&db).expect("open upgrades database");
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.cards.len(), 2);
    for card in &snapshot.cards {
        assert!(card.evidence.is_none(), "existing card gets NULL evidence");
    }
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("reopen direct");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("foreign keys");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));
    let stored: Option<String> = conn
        .query_row(
            "SELECT evidence_json FROM cards WHERE id = 'card-open'",
            [],
            |row| row.get(0),
        )
        .expect("stored evidence");
    assert_eq!(stored, None);
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' \
             AND name = 'cards_terminal_freeze'",
            [],
            |row| row.get(0),
        )
        .expect("trigger lookup");
    assert_eq!(count, 1);
    let error = conn
        .execute(
            "UPDATE cards SET evidence_json = '{\"whatChanged\":\"after\"}' \
             WHERE id = 'card-answered'",
            [],
        )
        .expect_err("upgraded database must freeze terminal evidence");
    assert!(
        error
            .to_string()
            .contains("answered or withdrawn cards are immutable")
    );
}

#[test]
fn upgrades_version_2_database_to_version_6() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    {
        let conn = Connection::open(&db).expect("direct open");
        conn.execute_batch(include_str!("../migrations/0001_baseline.sql"))
            .expect("baseline migration");
        conn.execute_batch(include_str!("../migrations/0002_cards.sql"))
            .expect("cards migration");
        conn.execute_batch("PRAGMA user_version = 2;")
            .expect("set version");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('record_id', 'test-record')",
            [],
        )
        .expect("meta");
        conn.execute(
            "INSERT INTO cards (id, project_id, task_id, drone_id, session_id, author, title, \
             status, current_revision_id, actions_json, read_at, answered_at, withdrawn_at, \
             created_at, updated_at) VALUES ('card-1', NULL, NULL, NULL, NULL, 'host', 'Existing', \
             'open', 'rev-1', '[]', NULL, NULL, NULL, 100, 100)",
            [],
        )
        .expect("existing card");
        conn.execute(
            "INSERT INTO card_revisions (revision_id, card_id, body, sha256, revision_number, \
             created_at) VALUES ('rev-1', 'card-1', 'body', ?1, 1, 100)",
            params!["a".repeat(64)],
        )
        .expect("existing revision");
    }

    let store = Store::open(&db).expect("open upgrades database");
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.cards.len(), 1);
    assert!(snapshot.cards.iter().all(|card| card.evidence.is_none()));
    assert_eq!(
        store.card_resolution("card-1").expect("resolution query"),
        None
    );
    assert!(
        store
            .wakes_for_card("card-1")
            .expect("wakes query")
            .is_empty()
    );
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("reopen direct");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));
}

#[test]
fn upgrades_version_3_database_to_version_6() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    {
        let conn = Connection::open(&db).expect("direct open");
        conn.execute_batch(include_str!("../migrations/0001_baseline.sql"))
            .expect("baseline migration");
        conn.execute_batch(include_str!("../migrations/0002_cards.sql"))
            .expect("cards migration");
        conn.execute_batch(include_str!("../migrations/0003_cards_resolution.sql"))
            .expect("resolution migration");
        conn.execute_batch("PRAGMA user_version = 3;")
            .expect("set version");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('record_id', 'test-record')",
            [],
        )
        .expect("meta");
        conn.execute(
            "INSERT INTO cards (id, project_id, task_id, drone_id, session_id, author, title, \
             status, current_revision_id, actions_json, read_at, answered_at, withdrawn_at, \
             created_at, updated_at) VALUES ('card-open', NULL, NULL, NULL, NULL, 'host', \
             'Open existing', 'open', 'rev-open', '[]', NULL, NULL, NULL, 100, 100)",
            [],
        )
        .expect("existing open card");
        conn.execute(
            "INSERT INTO card_revisions (revision_id, card_id, body, sha256, revision_number, \
             created_at) VALUES ('rev-open', 'card-open', 'body-open', ?1, 1, 100)",
            params!["a".repeat(64)],
        )
        .expect("existing open revision");
        conn.execute(
            "INSERT INTO cards (id, project_id, task_id, drone_id, session_id, author, title, \
             status, current_revision_id, actions_json, read_at, answered_at, withdrawn_at, \
             created_at, updated_at) VALUES ('card-answered', NULL, NULL, NULL, NULL, 'host', \
             'Answered existing', 'answered', 'rev-answered', \
             '[{\"id\":\"a\",\"label\":\"A\",\"default\":true}]', NULL, 120, NULL, 100, 120)",
            [],
        )
        .expect("existing answered card");
        conn.execute(
            "INSERT INTO card_revisions (revision_id, card_id, body, sha256, revision_number, \
             created_at) VALUES ('rev-answered', 'card-answered', 'body-answered', ?1, 1, 100)",
            params!["b".repeat(64)],
        )
        .expect("existing answered revision");
    }

    let store = Store::open(&db).expect("open upgrades database");
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.cards.len(), 2);
    let open = snapshot
        .cards
        .iter()
        .find(|card| card.id == "card-open")
        .expect("open card preserved");
    assert_eq!(open.title, "Open existing");
    assert_eq!(open.status, CardStatus::Open);
    assert!(open.evidence.is_none());
    let answered = snapshot
        .cards
        .iter()
        .find(|card| card.id == "card-answered")
        .expect("answered card preserved");
    assert_eq!(answered.title, "Answered existing");
    assert_eq!(answered.status, CardStatus::Answered);
    assert!(answered.evidence.is_none());
    assert_eq!(
        store
            .card_revision("card-open", "rev-open")
            .expect("open revision query")
            .expect("open revision preserved")
            .body,
        "body-open"
    );
    assert_eq!(
        store
            .card_revision("card-answered", "rev-answered")
            .expect("answered revision query")
            .expect("answered revision preserved")
            .body,
        "body-answered"
    );
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("reopen direct");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("foreign keys");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));
    for trigger in [
        "card_revisions_terminal_insert_freeze",
        "card_resolutions_terminal_insert_freeze",
    ] {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name = ?1",
                params![trigger],
                |row| row.get(0),
            )
            .expect("trigger lookup");
        assert_eq!(count, 1, "missing trigger {trigger}");
    }
    let revision_error = conn
        .execute(
            "INSERT INTO card_revisions (revision_id, card_id, body, sha256, \
             revision_number, created_at) VALUES ('rev-answered-2', 'card-answered', 'body', \
             ?1, 2, 150)",
            params!["c".repeat(64)],
        )
        .expect_err("upgraded database must reject terminal card revisions");
    assert!(
        revision_error
            .to_string()
            .contains("answered or withdrawn cards cannot receive revisions")
    );
}
