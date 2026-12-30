use std::path::Path;

use rusqlite::{Connection, params};
use tempfile::tempdir;
use tessik_contract::{
    ActorKind, CardAction, CardActionAuthoring, CardAuthoring, CardEvidence, CardEvidenceAuthoring,
    CardPictures, CardPicturesAuthoring, CardRevisedPayload, CardStatus, CardWithdrawn,
    CardWithdrawnPayload, CommandResult, EVENT_CARD_CREATED, EVENT_CARD_REVISED,
    EVENT_CARD_WITHDRAWN, EventActor, EventPayload, EventRefs,
};
use tessik_core::{
    CardActionSource, CardAuthorScope, CardEffectHostFacts, CardIds, CardRevisionChange,
    CardValidationError,
};
use tessik_store::{AnswerCardInput, EventsQuery, Store, StoreError, WithdrawCardInput};

const REVISED_BODY_SHA256: &str =
    "b9982f890d6ba095457a919063a101015fc0b6feadc669b70d4377b8828088e8";

fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

fn ids(card: u128, revision: u128) -> CardIds {
    CardIds {
        card_id: entity(card),
        revision_id: entity(revision),
    }
}

fn action(id: &str, label: &str, default: bool) -> CardActionAuthoring {
    CardActionAuthoring {
        id: id.to_string(),
        label: label.to_string(),
        default: Some(default),
        danger: None,
        declines: None,
        effect: None,
    }
}

fn decision_authoring(title: &str, body: &str) -> CardAuthoring {
    CardAuthoring {
        project_id: Some(entity(901)),
        task_id: Some(entity(902)),
        drone_id: None,
        session_id: Some(entity(904)),
        title: title.to_string(),
        body: body.to_string(),
        actions: vec![
            action("approve", "Approve", true),
            action("decline", "Decline", false),
        ],
        evidence: None,
    }
}

fn drone_decision_authoring(title: &str, task_id: &str, drone_id: &str) -> CardAuthoring {
    CardAuthoring {
        project_id: Some(entity(911)),
        task_id: Some(task_id.to_string()),
        drone_id: Some(drone_id.to_string()),
        session_id: Some(entity(914)),
        title: title.to_string(),
        body: "drone body".to_string(),
        actions: vec![
            action("approve", "Approve", true),
            action("decline", "Decline", false),
        ],
        evidence: None,
    }
}

fn evidence_authoring(what_changed: &str) -> CardEvidenceAuthoring {
    CardEvidenceAuthoring {
        what_changed: what_changed.to_string(),
        verified: "store lifecycle test".to_string(),
        risk: "Low risk".to_string(),
        not_done: "Nothing pending".to_string(),
        pictures: CardPicturesAuthoring::default(),
        checks: Vec::new(),
    }
}

fn expected_evidence(what_changed: &str) -> CardEvidence {
    CardEvidence {
        what_changed: what_changed.to_string(),
        verified: "store lifecycle test".to_string(),
        risk: "Low risk".to_string(),
        not_done: "Nothing pending".to_string(),
        pictures: CardPictures {
            before: Vec::new(),
            after: Vec::new(),
        },
        checks: Vec::new(),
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

fn table_count(db: &Path, table: &str) -> i64 {
    let conn = Connection::open(db).expect("direct open");
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .expect("count rows")
}

fn card_refs(card_id: &str) -> EventRefs {
    EventRefs {
        project_id: Some(entity(901)),
        task_id: Some(entity(902)),
        drone_id: None,
        card_id: Some(card_id.to_string()),
        session_id: Some(entity(904)),
        repo_id: None,
    }
}

fn answer_input(
    command_id: &str,
    card_id: &str,
    action_id: &str,
    created_at_ms: i64,
) -> AnswerCardInput {
    AnswerCardInput {
        command_id: command_id.to_string(),
        payload_hash: "answer-payload-hash".to_string(),
        card_id: card_id.to_string(),
        action_id: action_id.to_string(),
        answers: Vec::new(),
        source: CardActionSource::HostChrome,
        host_facts: CardEffectHostFacts::default(),
        created_at_ms,
    }
}

#[test]
fn answer_and_withdraw_preserve_evidence_and_freeze_rejects_evidence_mutation() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let answered_ids = ids(140, 141);
    let mut answered_authoring = decision_authoring("Answered evidence", "answered body");
    answered_authoring.evidence = Some(evidence_authoring("Answered evidence text"));
    store
        .emit_card(
            &CardAuthorScope::Host,
            &answered_authoring,
            answered_ids.clone(),
            1_000,
        )
        .expect("emit answered card");
    let answer_outcome = store
        .answer_card(answer_input(
            "answer-evidence",
            &answered_ids.card_id,
            "approve",
            2_000,
        ))
        .expect("answer card");
    let answer_payload_json = serde_json::to_string(&answer_outcome.committed_events[0].payload)
        .expect("serialize answer payload");
    assert!(
        !answer_outcome.committed_events[0]
            .payload
            .fields
            .contains_key("evidence")
    );
    assert!(!answer_payload_json.contains("Answered evidence text"));
    assert!(!answer_payload_json.contains("Low risk"));
    assert!(!answer_payload_json.contains("Nothing pending"));
    let answered = store
        .card_by_id(&answered_ids.card_id)
        .expect("read answered card")
        .expect("answered card exists");
    assert_eq!(
        answered.evidence,
        Some(expected_evidence("Answered evidence text"))
    );

    let withdrawn_ids = ids(150, 151);
    let mut withdrawn_authoring = decision_authoring("Withdrawn evidence", "withdrawn body");
    withdrawn_authoring.evidence = Some(evidence_authoring("Withdrawn evidence text"));
    store
        .emit_card(
            &CardAuthorScope::Host,
            &withdrawn_authoring,
            withdrawn_ids.clone(),
            1_000,
        )
        .expect("emit withdrawn card");
    let withdraw_outcome = store
        .withdraw_card(&CardAuthorScope::Host, &withdrawn_ids.card_id, 2_000)
        .expect("withdraw card");
    let withdraw_payload_json =
        serde_json::to_string(&withdraw_outcome.committed_events[0].payload)
            .expect("serialize withdraw payload");
    assert!(
        !withdraw_outcome.committed_events[0]
            .payload
            .fields
            .contains_key("evidence")
    );
    assert!(!withdraw_payload_json.contains("Withdrawn evidence text"));
    let withdrawn = store
        .card_by_id(&withdrawn_ids.card_id)
        .expect("read withdrawn card")
        .expect("withdrawn card exists");
    assert_eq!(
        withdrawn.evidence,
        Some(expected_evidence("Withdrawn evidence text"))
    );

    let view_withdrawn_ids = ids(152, 153);
    let mut view_authoring = decision_authoring("View withdrawal", "view body");
    view_authoring.evidence = Some(evidence_authoring("View withdrawn evidence text"));
    store
        .emit_card(
            &CardAuthorScope::Host,
            &view_authoring,
            view_withdrawn_ids.clone(),
            1_000,
        )
        .expect("emit view-withdrawn card");
    let view_outcome = store
        .withdraw_card_command(WithdrawCardInput {
            command_id: "withdraw-evidence-view".to_string(),
            payload_hash: "withdraw-evidence-view-hash".to_string(),
            card_id: view_withdrawn_ids.card_id.clone(),
            created_at_ms: 2_000,
        })
        .expect("withdraw card via view command");
    let view_payload_json = serde_json::to_string(&view_outcome.committed_events[0].payload)
        .expect("serialize view withdraw payload");
    assert!(
        !view_outcome.committed_events[0]
            .payload
            .fields
            .contains_key("evidence")
    );
    assert!(!view_payload_json.contains("View withdrawn evidence text"));
    assert_eq!(
        store
            .card_by_id(&view_withdrawn_ids.card_id)
            .expect("read view-withdrawn card")
            .expect("view-withdrawn card exists")
            .evidence,
        Some(expected_evidence("View withdrawn evidence text"))
    );

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(
        snapshot
            .cards
            .iter()
            .find(|card| card.id == answered_ids.card_id)
            .expect("answered card in snapshot")
            .evidence,
        Some(expected_evidence("Answered evidence text"))
    );
    assert_eq!(
        snapshot
            .cards
            .iter()
            .find(|card| card.id == withdrawn_ids.card_id)
            .expect("withdrawn card in snapshot")
            .evidence,
        Some(expected_evidence("Withdrawn evidence text"))
    );
    assert_eq!(
        snapshot
            .cards
            .iter()
            .find(|card| card.id == view_withdrawn_ids.card_id)
            .expect("view-withdrawn card in snapshot")
            .evidence,
        Some(expected_evidence("View withdrawn evidence text"))
    );
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    let answered_json: Option<String> = conn
        .query_row(
            "SELECT evidence_json FROM cards WHERE id = ?1",
            params![answered_ids.card_id],
            |row| row.get(0),
        )
        .expect("answered evidence json");
    assert_eq!(
        answered_json,
        Some(
            serde_json::to_string(&expected_evidence("Answered evidence text"))
                .expect("serialize answered evidence")
        )
    );
    for card_id in [
        &answered_ids.card_id,
        &withdrawn_ids.card_id,
        &view_withdrawn_ids.card_id,
    ] {
        let error = conn
            .execute(
                "UPDATE cards SET evidence_json = '{\"whatChanged\":\"mutated\"}' WHERE id = ?1",
                params![card_id],
            )
            .expect_err("terminal card evidence mutation must be rejected");
        assert!(
            error
                .to_string()
                .contains("answered or withdrawn cards are immutable"),
            "unexpected freeze error for {card_id}: {error}"
        );
    }
    drop(conn);
}

#[test]
fn revise_card_retains_and_replaces_evidence_through_card_by_id_and_snapshot() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let card_ids = ids(160, 161);
    let mut authoring = decision_authoring("Evidence revision", "first body");
    authoring.evidence = Some(evidence_authoring("Initial evidence text"));
    let emitted = store
        .emit_card(&CardAuthorScope::Host, &authoring, card_ids.clone(), 1_000)
        .expect("emit card with evidence");
    assert_eq!(
        emitted.card.evidence,
        Some(expected_evidence("Initial evidence text"))
    );

    let retained_revision_id = entity(162);
    let retained = store
        .revise_card(
            &CardAuthorScope::Host,
            &card_ids.card_id,
            &retained_revision_id,
            &CardRevisionChange {
                title: Some("Retained title".to_string()),
                body: Some("retained body".to_string()),
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect("revision without evidence retains current evidence");
    assert_eq!(
        retained.card.evidence,
        Some(expected_evidence("Initial evidence text"))
    );
    assert_eq!(
        store
            .card_by_id(&card_ids.card_id)
            .expect("read card by id")
            .expect("card exists")
            .evidence,
        Some(expected_evidence("Initial evidence text"))
    );
    assert_eq!(
        store
            .snapshot()
            .expect("snapshot")
            .cards
            .into_iter()
            .find(|card| card.id == card_ids.card_id)
            .expect("card in snapshot")
            .evidence,
        Some(expected_evidence("Initial evidence text"))
    );

    let replaced_revision_id = entity(163);
    let replaced = store
        .revise_card(
            &CardAuthorScope::Host,
            &card_ids.card_id,
            &replaced_revision_id,
            &CardRevisionChange {
                title: None,
                body: None,
                actions: None,
                evidence: Some(expected_evidence("Replacement evidence text")),
            },
            3_000,
        )
        .expect("revision with evidence replaces current evidence");
    assert_eq!(
        replaced.card.evidence,
        Some(expected_evidence("Replacement evidence text"))
    );
    assert_eq!(replaced.revision.revision_number, 3);
    assert_eq!(
        store
            .card_by_id(&card_ids.card_id)
            .expect("read replaced card")
            .expect("card exists"),
        replaced.card
    );
    assert_eq!(
        store
            .snapshot()
            .expect("replaced snapshot")
            .cards
            .into_iter()
            .find(|card| card.id == card_ids.card_id)
            .expect("replaced card in snapshot")
            .evidence,
        Some(expected_evidence("Replacement evidence text"))
    );

    let revised_event = &replaced.committed_events[0];
    assert_eq!(revised_event.event_type, EVENT_CARD_REVISED);
    assert_eq!(
        revised_event
            .payload
            .fields
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["cardId", "revisionId", "status", "title"]
    );
    let payload_json =
        serde_json::to_string(&revised_event.payload).expect("serialize revised payload");
    assert!(!revised_event.payload.fields.contains_key("evidence"));
    assert!(!payload_json.contains("Replacement evidence text"));
    assert!(!payload_json.contains("store lifecycle test"));
    assert!(!payload_json.contains("Low risk"));
    assert!(!payload_json.contains("Nothing pending"));

    let added_ids = ids(164, 165);
    let emitted_without_evidence = store
        .emit_card(
            &CardAuthorScope::Host,
            &decision_authoring("No evidence yet", "body"),
            added_ids.clone(),
            4_000,
        )
        .expect("emit card without evidence");
    assert_eq!(emitted_without_evidence.card.evidence, None);
    let added = store
        .revise_card(
            &CardAuthorScope::Host,
            &added_ids.card_id,
            &entity(166),
            &CardRevisionChange {
                title: None,
                body: None,
                actions: None,
                evidence: Some(expected_evidence("Added later evidence text")),
            },
            5_000,
        )
        .expect("revision adds evidence");
    assert_eq!(
        added.card.evidence,
        Some(expected_evidence("Added later evidence text"))
    );
    assert_eq!(
        store
            .card_by_id(&added_ids.card_id)
            .expect("read added card")
            .expect("added card exists")
            .evidence,
        Some(expected_evidence("Added later evidence text"))
    );
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    let stored: Option<String> = conn
        .query_row(
            "SELECT evidence_json FROM cards WHERE id = ?1",
            params![card_ids.card_id],
            |row| row.get(0),
        )
        .expect("stored replaced evidence");
    assert_eq!(
        stored,
        Some(
            serde_json::to_string(&expected_evidence("Replacement evidence text"))
                .expect("serialize replacement evidence")
        )
    );
    drop(conn);
}

#[test]
fn failed_revision_rolls_back_evidence_revision_and_events_atomically() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let card_ids = ids(170, 171);
    let mut authoring = decision_authoring("Original title", "original body");
    authoring.evidence = Some(evidence_authoring("Original evidence text"));
    store
        .emit_card(&CardAuthorScope::Host, &authoring, card_ids.clone(), 1_000)
        .expect("emit card");

    let second_revision_id = entity(172);
    let second = store
        .revise_card(
            &CardAuthorScope::Host,
            &card_ids.card_id,
            &second_revision_id,
            &CardRevisionChange {
                title: Some("Revision two".to_string()),
                body: Some("body two".to_string()),
                actions: None,
                evidence: Some(expected_evidence("Second evidence text")),
            },
            2_000,
        )
        .expect("second revision");
    let baseline = store
        .card_by_id(&card_ids.card_id)
        .expect("read baseline card")
        .expect("baseline card exists");
    assert_eq!(baseline, second.card);
    assert_eq!(table_count(&db, "card_revisions"), 2);
    assert_eq!(events_for_card(&store, &card_ids.card_id).len(), 2);
    assert_eq!(store.snapshot().expect("baseline snapshot").seq, 2);

    let admin = Connection::open(&db).expect("admin connection");
    admin
        .execute_batch(
            "PRAGMA busy_timeout = 5000;
             CREATE TRIGGER fail_card_revised_event
             BEFORE INSERT ON events
             WHEN NEW.type = 'card_revised'
             BEGIN
                 SELECT RAISE(ABORT, 'forced revised failure');
             END;",
        )
        .expect("install failure trigger");

    let failed_revision_id = entity(173);
    let error = store
        .revise_card(
            &CardAuthorScope::Host,
            &card_ids.card_id,
            &failed_revision_id,
            &CardRevisionChange {
                title: Some("Revision three".to_string()),
                body: Some("body three".to_string()),
                actions: None,
                evidence: Some(expected_evidence("Rejected evidence text")),
            },
            3_000,
        )
        .expect_err("forced revision failure");
    assert!(matches!(
        error,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));

    assert_eq!(table_count(&db, "card_revisions"), 2);
    let events = events_for_card(&store, &card_ids.card_id);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].event_type, EVENT_CARD_CREATED);
    assert_eq!(events[1].event_type, EVENT_CARD_REVISED);
    assert_eq!(store.snapshot().expect("snapshot after failure").seq, 2);
    assert_eq!(
        store
            .card_by_id(&card_ids.card_id)
            .expect("read card after failure")
            .expect("card exists"),
        baseline
    );
    assert_eq!(
        store
            .card_revision(&card_ids.card_id, &failed_revision_id)
            .expect("query failed revision"),
        None
    );
    let stored_after_failure: Option<String> = admin
        .query_row(
            "SELECT evidence_json FROM cards WHERE id = ?1",
            params![card_ids.card_id],
            |row| row.get(0),
        )
        .expect("stored evidence after failure");
    assert_eq!(
        stored_after_failure,
        Some(
            serde_json::to_string(&expected_evidence("Second evidence text"))
                .expect("serialize second evidence")
        )
    );

    admin
        .execute_batch("DROP TRIGGER fail_card_revised_event;")
        .expect("drop failure trigger");

    let invalid = store
        .revise_card(
            &CardAuthorScope::Host,
            &card_ids.card_id,
            &entity(174),
            &CardRevisionChange {
                title: Some("Invalid evidence".to_string()),
                body: Some("invalid body".to_string()),
                actions: None,
                evidence: Some(CardEvidence {
                    what_changed: "Invalid".to_string(),
                    verified: "Invalid".to_string(),
                    risk: "   ".to_string(),
                    not_done: "Invalid".to_string(),
                    pictures: CardPictures {
                        before: Vec::new(),
                        after: Vec::new(),
                    },
                    checks: Vec::new(),
                }),
            },
            3_500,
        )
        .expect_err("invalid evidence revision refused");
    match invalid {
        StoreError::InvalidInput(message) => {
            assert_eq!(message, CardValidationError::EmptyEvidenceText.message())
        }
        other => panic!("unexpected invalid evidence error: {other:?}"),
    }
    assert_eq!(table_count(&db, "card_revisions"), 2);
    assert_eq!(events_for_card(&store, &card_ids.card_id).len(), 2);
    assert_eq!(
        store
            .card_by_id(&card_ids.card_id)
            .expect("read card after invalid")
            .expect("card exists"),
        baseline
    );
    drop(admin);

    let retried_revision_id = entity(173);
    let retried = store
        .revise_card(
            &CardAuthorScope::Host,
            &card_ids.card_id,
            &retried_revision_id,
            &CardRevisionChange {
                title: Some("Revision three".to_string()),
                body: Some("body three".to_string()),
                actions: None,
                evidence: Some(expected_evidence("Third evidence text")),
            },
            4_000,
        )
        .expect("revision succeeds after rollback");
    assert_eq!(
        retried.card.evidence,
        Some(expected_evidence("Third evidence text"))
    );
    assert_eq!(retried.revision.revision_number, 3);
    assert_eq!(table_count(&db, "card_revisions"), 3);
    let events = events_for_card(&store, &card_ids.card_id);
    assert_eq!(events.len(), 3);
    assert_eq!(events[2].seq, 3);
    assert_eq!(store.snapshot().expect("final snapshot").seq, 3);
    assert_eq!(
        store
            .card_by_id(&card_ids.card_id)
            .expect("read retried card")
            .expect("card exists"),
        retried.card
    );
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open after retry");
    let stored_retry: Option<String> = conn
        .query_row(
            "SELECT evidence_json FROM cards WHERE id = ?1",
            params![card_ids.card_id],
            |row| row.get(0),
        )
        .expect("stored retried evidence");
    assert_eq!(
        stored_retry,
        Some(
            serde_json::to_string(&expected_evidence("Third evidence text"))
                .expect("serialize third evidence")
        )
    );
}

#[test]
fn revise_card_appends_immutable_revisions_and_updates_current_card_state() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let card_ids = ids(1, 2);
    let emitted = store
        .emit_card(
            &CardAuthorScope::Host,
            &decision_authoring("Original title", "first body"),
            card_ids.clone(),
            1_000,
        )
        .expect("emit card");
    let original_actions = emitted.card.actions.clone();
    assert_eq!(original_actions.len(), 2);

    let first_revision_id = entity(3);
    let first = store
        .revise_card(
            &CardAuthorScope::Host,
            &card_ids.card_id,
            &first_revision_id,
            &CardRevisionChange {
                title: Some("Revised title".to_string()),
                body: Some("revised body".to_string()),
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect("first revision");

    let expected_actions_json_action = CardAction {
        id: "approve".to_string(),
        label: "Approve".to_string(),
        default: Some(true),
        danger: None,
        declines: None,
        effect: None,
    };
    assert_eq!(first.card.id, card_ids.card_id);
    assert_eq!(first.card.title, "Revised title");
    assert_eq!(first.card.status, CardStatus::Open);
    assert_eq!(first.card.current_revision_id, first_revision_id);
    assert_eq!(first.card.actions, original_actions);
    assert!(first.card.actions.contains(&expected_actions_json_action));
    assert_eq!(first.card.created_at_ms, 1_000);
    assert_eq!(first.card.updated_at_ms, 2_000);
    assert_eq!(first.card.withdrawn_at_ms, None);

    assert_eq!(first.revision.revision_id, first_revision_id);
    assert_eq!(first.revision.card_id, card_ids.card_id);
    assert_eq!(first.revision.body, "revised body");
    assert_eq!(first.revision.sha256, REVISED_BODY_SHA256);
    assert_eq!(first.revision.revision_number, 2);
    assert_eq!(first.revision.created_at_ms, 2_000);

    assert_eq!(first.committed_events.len(), 1);
    let first_event = &first.committed_events[0];
    assert_eq!(first_event.seq, 2);
    assert_eq!(first_event.event_type, EVENT_CARD_REVISED);
    assert_eq!(
        first_event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(first_event.refs, card_refs(&card_ids.card_id));
    assert_eq!(first_event.created_at_ms, 2_000);
    assert_eq!(
        first_event.payload,
        EventPayload::from_card_revised(&CardRevisedPayload {
            card_id: card_ids.card_id.clone(),
            revision_id: first_revision_id.clone(),
            title: "Revised title".to_string(),
            status: CardStatus::Open,
        })
    );
    assert_eq!(
        first_event
            .payload
            .fields
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec!["cardId", "revisionId", "status", "title"]
    );
    assert!(!format!("{:?}", first_event.payload).contains("revised body"));

    let second_revision_id = entity(4);
    let second = store
        .revise_card(
            &CardAuthorScope::Host,
            &card_ids.card_id,
            &second_revision_id,
            &CardRevisionChange {
                title: None,
                body: None,
                actions: Some(vec![action("next", "Next", true)]),
                evidence: None,
            },
            3_000,
        )
        .expect("second revision");

    assert_eq!(second.card.title, "Revised title");
    assert_eq!(second.card.current_revision_id, second_revision_id);
    assert_eq!(second.card.status, CardStatus::Open);
    assert_eq!(second.card.updated_at_ms, 3_000);
    assert_eq!(
        second.card.actions,
        vec![CardAction {
            id: "next".to_string(),
            label: "Next".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: None,
        }]
    );
    assert_eq!(second.revision.revision_number, 3);
    assert_eq!(second.revision.body, "revised body");
    assert_eq!(second.revision.sha256, REVISED_BODY_SHA256);
    assert_eq!(second.revision.created_at_ms, 3_000);
    assert_eq!(second.committed_events.len(), 1);
    assert_eq!(second.committed_events[0].seq, 3);
    assert_eq!(second.committed_events[0].event_type, EVENT_CARD_REVISED);
    assert_eq!(
        second.committed_events[0].payload,
        EventPayload::from_card_revised(&CardRevisedPayload {
            card_id: card_ids.card_id.clone(),
            revision_id: second_revision_id.clone(),
            title: "Revised title".to_string(),
            status: CardStatus::Open,
        })
    );

    let stored_card = store
        .card_by_id(&card_ids.card_id)
        .expect("read card")
        .expect("card exists");
    assert_eq!(stored_card, second.card);

    let prior_revision = store
        .card_revision(&card_ids.card_id, &card_ids.revision_id)
        .expect("read prior revision")
        .expect("prior revision exists");
    assert_eq!(prior_revision.revision_number, 1);
    assert_eq!(prior_revision.body, "first body");
    assert_eq!(
        prior_revision.sha256,
        "920de5214f0d1366297d417e04180cfe6939c853d544ddfeea9e9c030ced9c41"
    );
    assert_eq!(prior_revision.created_at_ms, 1_000);

    let stored_first = store
        .card_revision(&card_ids.card_id, &first_revision_id)
        .expect("read first revision")
        .expect("first revision exists");
    assert_eq!(stored_first, first.revision);

    let stored_second = store
        .card_revision(&card_ids.card_id, &second_revision_id)
        .expect("read second revision")
        .expect("second revision exists");
    assert_eq!(stored_second, second.revision);

    let events = events_for_card(&store, &card_ids.card_id);
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].event_type, EVENT_CARD_CREATED);
    assert_eq!(events[1].event_type, EVENT_CARD_REVISED);
    assert_eq!(events[2].event_type, EVENT_CARD_REVISED);
    assert_eq!(table_count(&db, "card_revisions"), 3);
    store.close_clean().expect("close clean");
}

#[test]
fn revise_card_enforces_authorship_policy_and_rolls_back_failures() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let host_ids = ids(10, 11);
    let host_emitted = store
        .emit_card(
            &CardAuthorScope::Host,
            &decision_authoring("Host card", "host body"),
            host_ids.clone(),
            1_000,
        )
        .expect("emit host card");

    let mind_error = store
        .revise_card(
            &CardAuthorScope::Mind,
            &host_ids.card_id,
            &entity(12),
            &CardRevisionChange {
                title: Some("Hijacked".to_string()),
                body: None,
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect_err("mind cannot revise host card");
    assert!(matches!(mind_error, StoreError::Forbidden));

    let drone_error = store
        .revise_card(
            &CardAuthorScope::Drone {
                task_id: entity(902),
                drone_id: entity(903),
            },
            &host_ids.card_id,
            &entity(12),
            &CardRevisionChange {
                title: Some("Hijacked".to_string()),
                body: None,
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect_err("drone cannot revise host card");
    assert!(matches!(drone_error, StoreError::Forbidden));

    let invalid_body_error = store
        .revise_card(
            &CardAuthorScope::Host,
            &host_ids.card_id,
            &entity(12),
            &CardRevisionChange {
                title: None,
                body: Some("x".repeat(65_537)),
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect_err("oversized body refused");
    match invalid_body_error {
        StoreError::InvalidInput(message) => {
            assert_eq!(message, CardValidationError::BodyTooLong.message())
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let empty_title_error = store
        .revise_card(
            &CardAuthorScope::Host,
            &host_ids.card_id,
            &entity(12),
            &CardRevisionChange {
                title: Some("   ".to_string()),
                body: None,
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect_err("empty title refused");
    match empty_title_error {
        StoreError::InvalidInput(message) => {
            assert_eq!(message, CardValidationError::EmptyTitle.message())
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let empty_revision_error = store
        .revise_card(
            &CardAuthorScope::Host,
            &host_ids.card_id,
            "",
            &CardRevisionChange {
                title: Some("Valid".to_string()),
                body: None,
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect_err("empty revision id refused");
    assert!(matches!(empty_revision_error, StoreError::InvalidInput(_)));

    let missing_error = store
        .revise_card(
            &CardAuthorScope::Host,
            &entity(999),
            &entity(12),
            &CardRevisionChange {
                title: Some("Valid".to_string()),
                body: None,
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect_err("missing card refused");
    assert!(matches!(missing_error, StoreError::NotFound));

    let negative_time = store
        .revise_card(
            &CardAuthorScope::Host,
            &host_ids.card_id,
            &entity(12),
            &CardRevisionChange {
                title: Some("Valid".to_string()),
                body: None,
                actions: None,
                evidence: None,
            },
            -1,
        )
        .expect_err("negative timestamp refused");
    assert!(matches!(negative_time, StoreError::InvalidInput(_)));

    assert_eq!(
        store
            .card_by_id(&host_ids.card_id)
            .expect("read host card")
            .expect("host card exists"),
        host_emitted.card
    );
    assert_eq!(table_count(&db, "card_revisions"), 1);
    assert_eq!(table_count(&db, "events"), 1);
    let snapshot = store.snapshot().expect("snapshot unchanged");
    assert_eq!(snapshot.seq, 1);

    let mind_ids = ids(20, 21);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &decision_authoring("Mind card", "mind body"),
            mind_ids.clone(),
            1_000,
        )
        .expect("emit mind card");

    let host_forbidden = store
        .revise_card(
            &CardAuthorScope::Host,
            &mind_ids.card_id,
            &entity(22),
            &CardRevisionChange {
                title: Some("Host edit".to_string()),
                body: None,
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect_err("host cannot revise mind card");
    assert!(matches!(host_forbidden, StoreError::Forbidden));

    let mind_revised = store
        .revise_card(
            &CardAuthorScope::Mind,
            &mind_ids.card_id,
            &entity(22),
            &CardRevisionChange {
                title: Some("Mind edit".to_string()),
                body: None,
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect("mind revises own card");
    assert_eq!(mind_revised.card.title, "Mind edit");
    assert_eq!(
        mind_revised.committed_events[0].actor,
        EventActor {
            kind: ActorKind::Mind
        }
    );

    let task_id = entity(930);
    let drone_id = entity(931);
    let drone_ids = ids(30, 31);
    store
        .emit_card(
            &CardAuthorScope::Drone {
                task_id: task_id.clone(),
                drone_id: drone_id.clone(),
            },
            &drone_decision_authoring("Drone card", &task_id, &drone_id),
            drone_ids.clone(),
            1_000,
        )
        .expect("emit drone card");

    let wrong_scope = store
        .revise_card(
            &CardAuthorScope::Drone {
                task_id: task_id.clone(),
                drone_id: entity(932),
            },
            &drone_ids.card_id,
            &entity(32),
            &CardRevisionChange {
                title: Some("Wrong scope".to_string()),
                body: None,
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect_err("wrong drone scope refused");
    assert!(matches!(wrong_scope, StoreError::Forbidden));

    let drone_revised = store
        .revise_card(
            &CardAuthorScope::Drone { task_id, drone_id },
            &drone_ids.card_id,
            &entity(32),
            &CardRevisionChange {
                title: Some("Drone edit".to_string()),
                body: None,
                actions: None,
                evidence: None,
            },
            2_000,
        )
        .expect("drone revises own card");
    assert_eq!(drone_revised.card.title, "Drone edit");
    assert_eq!(
        drone_revised.committed_events[0].actor,
        EventActor {
            kind: ActorKind::Drone
        }
    );

    store
        .withdraw_card(&CardAuthorScope::Host, &host_ids.card_id, 3_000)
        .expect("withdraw host card");
    let closed_revise = store
        .revise_card(
            &CardAuthorScope::Host,
            &host_ids.card_id,
            &entity(13),
            &CardRevisionChange {
                title: Some("No more".to_string()),
                body: None,
                actions: None,
                evidence: None,
            },
            4_000,
        )
        .expect_err("withdrawn card cannot be revised");
    assert!(matches!(closed_revise, StoreError::CardNotOpen));
    assert_eq!(
        store
            .card_revision(&host_ids.card_id, &entity(13))
            .expect("query absent revision"),
        None
    );
    assert_eq!(
        events_for_card(&store, &host_ids.card_id)
            .iter()
            .filter(|event| event.event_type == EVENT_CARD_REVISED)
            .count(),
        0
    );
    store.close_clean().expect("close clean");
}

#[test]
fn withdraw_card_shared_authoring_enforces_scope_and_refuses_terminal_cards() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let host_ids = ids(40, 41);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &decision_authoring("Host withdraw", "host body"),
            host_ids.clone(),
            1_000,
        )
        .expect("emit host card");

    let wrong_author = store
        .withdraw_card(&CardAuthorScope::Mind, &host_ids.card_id, 2_000)
        .expect_err("mind cannot withdraw host card");
    assert!(matches!(wrong_author, StoreError::Forbidden));

    let outcome = store
        .withdraw_card(&CardAuthorScope::Host, &host_ids.card_id, 2_000)
        .expect("host withdraws card");
    assert_eq!(outcome.card.id, host_ids.card_id);
    assert_eq!(outcome.card.status, CardStatus::Withdrawn);
    assert_eq!(outcome.card.withdrawn_at_ms, Some(2_000));
    assert_eq!(outcome.card.updated_at_ms, 2_000);
    assert_eq!(outcome.card.title, "Host withdraw");
    assert_eq!(outcome.card.current_revision_id, host_ids.revision_id);
    assert_eq!(outcome.card.answered_at_ms, None);
    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    assert_eq!(event.seq, 2);
    assert_eq!(event.event_type, EVENT_CARD_WITHDRAWN);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.refs, card_refs(&host_ids.card_id));
    assert_eq!(event.created_at_ms, 2_000);
    assert_eq!(
        event.payload,
        EventPayload::from_card_withdrawn(&CardWithdrawnPayload {
            card_id: host_ids.card_id.clone(),
            revision_id: host_ids.revision_id.clone(),
            title: "Host withdraw".to_string(),
            status: CardStatus::Withdrawn,
        })
    );
    assert_eq!(event.payload.fields.len(), 4);

    let again = store
        .withdraw_card(&CardAuthorScope::Host, &host_ids.card_id, 3_000)
        .expect_err("withdrawn card cannot be withdrawn again");
    assert!(matches!(again, StoreError::CardNotOpen));

    let missing = store
        .withdraw_card(&CardAuthorScope::Host, &entity(999), 2_000)
        .expect_err("missing card");
    assert!(matches!(missing, StoreError::NotFound));

    let empty_card = store
        .withdraw_card(&CardAuthorScope::Host, "", 2_000)
        .expect_err("empty card id");
    assert!(matches!(empty_card, StoreError::InvalidInput(_)));

    let negative_time = store
        .withdraw_card(&CardAuthorScope::Host, &host_ids.card_id, -1)
        .expect_err("negative timestamp");
    assert!(matches!(negative_time, StoreError::InvalidInput(_)));

    let mind_ids = ids(50, 51);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &decision_authoring("Mind withdraw", "mind body"),
            mind_ids.clone(),
            1_000,
        )
        .expect("emit mind card");
    let host_for_mind = store
        .withdraw_card(&CardAuthorScope::Host, &mind_ids.card_id, 2_000)
        .expect_err("host cannot withdraw mind card");
    assert!(matches!(host_for_mind, StoreError::Forbidden));
    let mind_outcome = store
        .withdraw_card(&CardAuthorScope::Mind, &mind_ids.card_id, 2_000)
        .expect("mind withdraws own card");
    assert_eq!(
        mind_outcome.committed_events[0].actor,
        EventActor {
            kind: ActorKind::Mind
        }
    );

    let task_id = entity(940);
    let drone_id = entity(941);
    let drone_ids = ids(60, 61);
    store
        .emit_card(
            &CardAuthorScope::Drone {
                task_id: task_id.clone(),
                drone_id: drone_id.clone(),
            },
            &drone_decision_authoring("Drone withdraw", &task_id, &drone_id),
            drone_ids.clone(),
            1_000,
        )
        .expect("emit drone card");
    let wrong_scope = store
        .withdraw_card(
            &CardAuthorScope::Drone {
                task_id: task_id.clone(),
                drone_id: entity(942),
            },
            &drone_ids.card_id,
            2_000,
        )
        .expect_err("wrong drone scope refused");
    assert!(matches!(wrong_scope, StoreError::Forbidden));
    let drone_outcome = store
        .withdraw_card(
            &CardAuthorScope::Drone { task_id, drone_id },
            &drone_ids.card_id,
            2_000,
        )
        .expect("drone withdraws own card");
    assert_eq!(drone_outcome.card.status, CardStatus::Withdrawn);
    assert_eq!(
        drone_outcome.committed_events[0].actor,
        EventActor {
            kind: ActorKind::Drone
        }
    );

    let answered_ids = ids(70, 71);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &decision_authoring("Answered card", "answered body"),
            answered_ids.clone(),
            1_000,
        )
        .expect("emit answered card");
    store
        .answer_card(answer_input(
            "answer-1",
            &answered_ids.card_id,
            "approve",
            2_000,
        ))
        .expect("answer card");
    let withdraw_answered = store
        .withdraw_card(&CardAuthorScope::Host, &answered_ids.card_id, 3_000)
        .expect_err("answered card cannot be withdrawn");
    assert!(matches!(withdraw_answered, StoreError::CardNotOpen));

    let answer_withdrawn = store
        .answer_card(answer_input(
            "answer-2",
            &host_ids.card_id,
            "approve",
            4_000,
        ))
        .expect_err("withdrawn card cannot be answered");
    assert!(matches!(answer_withdrawn, StoreError::CardNotOpen));

    assert_eq!(
        store
            .card_resolution(&host_ids.card_id)
            .expect("resolution query"),
        None
    );
    assert_eq!(
        events_for_card(&store, &host_ids.card_id)
            .iter()
            .filter(|event| event.event_type == tessik_contract::EVENT_CARD_ANSWERED)
            .count(),
        0
    );
    let host_events = events_for_card(&store, &host_ids.card_id);
    assert_eq!(host_events.len(), 2);
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    assert!(
        conn.execute(
            "UPDATE cards SET title = 'Frozen' WHERE id = ?1",
            params![host_ids.card_id],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO card_revisions (revision_id, card_id, body, sha256, revision_number, \
             created_at) VALUES (?1, ?2, 'body', ?3, 2, 5000)",
            params![entity(49), host_ids.card_id, "a".repeat(64)],
        )
        .is_err()
    );
    drop(conn);
}

#[test]
fn withdraw_view_command_commits_replay_conflicts_and_forbids_non_host_cards() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let host_ids = ids(80, 81);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &decision_authoring("Withdraw view", "host body"),
            host_ids.clone(),
            1_000,
        )
        .expect("emit host card");

    let input = WithdrawCardInput {
        command_id: "withdraw-cmd-1".to_string(),
        payload_hash: "withdraw-payload-1".to_string(),
        card_id: host_ids.card_id.clone(),
        created_at_ms: 2_000,
    };
    let outcome = store
        .withdraw_card_command(input.clone())
        .expect("withdraw view command");
    assert_eq!(
        outcome.result,
        CommandResult::CardWithdrawn(CardWithdrawn {
            card_id: host_ids.card_id.clone(),
        })
    );
    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    assert_eq!(event.seq, 2);
    assert_eq!(event.event_type, EVENT_CARD_WITHDRAWN);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.refs, card_refs(&host_ids.card_id));
    assert_withdraw_payload(event.payload.clone(), &host_ids);
    assert_eq!(table_count(&db, "command_receipts"), 1);
    assert_eq!(table_count(&db, "events"), 2);
    assert_eq!(
        store
            .card_by_id(&host_ids.card_id)
            .expect("read card")
            .expect("card exists")
            .status,
        CardStatus::Withdrawn
    );
    assert_eq!(
        store
            .card_by_id(&host_ids.card_id)
            .expect("read card")
            .expect("card exists")
            .withdrawn_at_ms,
        Some(2_000)
    );

    let replay = store
        .withdraw_card_command(input.clone())
        .expect("replay stored result");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(table_count(&db, "command_receipts"), 1);
    assert_eq!(table_count(&db, "events"), 2);

    let conflict = store
        .withdraw_card_command(WithdrawCardInput {
            payload_hash: "withdraw-payload-2".to_string(),
            ..input.clone()
        })
        .expect_err("same command id with different payload conflicts");
    assert!(matches!(conflict, StoreError::Conflict));

    let already_closed = store
        .withdraw_card_command(WithdrawCardInput {
            command_id: "withdraw-cmd-2".to_string(),
            payload_hash: "withdraw-payload-2".to_string(),
            card_id: host_ids.card_id.clone(),
            created_at_ms: 3_000,
        })
        .expect_err("different command id conflicts on withdrawn card");
    assert!(matches!(already_closed, StoreError::CardNotOpen));

    let missing = store
        .withdraw_card_command(WithdrawCardInput {
            command_id: "withdraw-cmd-3".to_string(),
            payload_hash: "withdraw-payload-3".to_string(),
            card_id: entity(999),
            created_at_ms: 3_000,
        })
        .expect_err("missing card");
    assert!(matches!(missing, StoreError::NotFound));

    for invalid in [
        WithdrawCardInput {
            command_id: String::new(),
            payload_hash: "hash".to_string(),
            card_id: host_ids.card_id.clone(),
            created_at_ms: 3_000,
        },
        WithdrawCardInput {
            command_id: "withdraw-cmd-4".to_string(),
            payload_hash: String::new(),
            card_id: host_ids.card_id.clone(),
            created_at_ms: 3_000,
        },
        WithdrawCardInput {
            command_id: "withdraw-cmd-5".to_string(),
            payload_hash: "hash".to_string(),
            card_id: String::new(),
            created_at_ms: 3_000,
        },
        WithdrawCardInput {
            command_id: "withdraw-cmd-6".to_string(),
            payload_hash: "hash".to_string(),
            card_id: host_ids.card_id.clone(),
            created_at_ms: -1,
        },
    ] {
        let error = store
            .withdraw_card_command(invalid)
            .expect_err("invalid withdraw input");
        assert!(matches!(error, StoreError::InvalidInput(_)));
    }
    assert_eq!(table_count(&db, "command_receipts"), 1);

    let mind_ids = ids(90, 91);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &decision_authoring("Mind view", "mind body"),
            mind_ids.clone(),
            1_000,
        )
        .expect("emit mind card");
    let mind_forbidden = store
        .withdraw_card_command(WithdrawCardInput {
            command_id: "withdraw-cmd-mind".to_string(),
            payload_hash: "withdraw-mind".to_string(),
            card_id: mind_ids.card_id.clone(),
            created_at_ms: 3_000,
        })
        .expect_err("view cannot withdraw mind card");
    assert!(matches!(mind_forbidden, StoreError::Forbidden));
    assert_eq!(
        store
            .card_by_id(&mind_ids.card_id)
            .expect("read mind card")
            .expect("mind card exists")
            .status,
        CardStatus::Open
    );
    assert_eq!(table_count(&db, "command_receipts"), 1);

    let task_id = entity(950);
    let drone_id = entity(951);
    let drone_ids = ids(100, 101);
    store
        .emit_card(
            &CardAuthorScope::Drone {
                task_id: task_id.clone(),
                drone_id: drone_id.clone(),
            },
            &drone_decision_authoring("Drone view", &task_id, &drone_id),
            drone_ids.clone(),
            1_000,
        )
        .expect("emit drone card");
    let drone_forbidden = store
        .withdraw_card_command(WithdrawCardInput {
            command_id: "withdraw-cmd-drone".to_string(),
            payload_hash: "withdraw-drone".to_string(),
            card_id: drone_ids.card_id.clone(),
            created_at_ms: 3_000,
        })
        .expect_err("view cannot withdraw drone card");
    assert!(matches!(drone_forbidden, StoreError::Forbidden));

    let answered_ids = ids(110, 111);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &decision_authoring("Answered view", "answered body"),
            answered_ids.clone(),
            1_000,
        )
        .expect("emit answered card");
    store
        .answer_card(answer_input(
            "answer-view",
            &answered_ids.card_id,
            "approve",
            2_000,
        ))
        .expect("answer host card");
    let answered_withdraw = store
        .withdraw_card_command(WithdrawCardInput {
            command_id: "withdraw-cmd-answered".to_string(),
            payload_hash: "withdraw-answered".to_string(),
            card_id: answered_ids.card_id.clone(),
            created_at_ms: 3_000,
        })
        .expect_err("answered card cannot be withdrawn from view");
    assert!(matches!(answered_withdraw, StoreError::CardNotOpen));

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 6);
    store.close_clean().expect("close clean");
}

fn assert_withdraw_payload(payload: EventPayload, card_ids: &CardIds) {
    assert_eq!(
        payload,
        EventPayload::from_card_withdrawn(&CardWithdrawnPayload {
            card_id: card_ids.card_id.clone(),
            revision_id: card_ids.revision_id.clone(),
            title: "Withdraw view".to_string(),
            status: CardStatus::Withdrawn,
        })
    );
}

#[test]
fn withdraw_view_command_replays_before_authorization_and_keeps_mind_drone_errors_typed() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let card_ids = ids(120, 121);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &decision_authoring("Replay order", "body"),
            card_ids.clone(),
            1_000,
        )
        .expect("emit card");

    let input = WithdrawCardInput {
        command_id: "withdraw-replay".to_string(),
        payload_hash: "hash-1".to_string(),
        card_id: card_ids.card_id.clone(),
        created_at_ms: 2_000,
    };
    let first = store
        .withdraw_card_command(input.clone())
        .expect("withdraw succeeds");
    let replay = store
        .withdraw_card_command(input)
        .expect("replay succeeds even after card is terminal");
    assert_eq!(replay.result, first.result);
    assert!(replay.committed_events.is_empty());

    let mind_ids = ids(122, 123);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &decision_authoring("Replay mind", "mind body"),
            mind_ids.clone(),
            1_000,
        )
        .expect("emit mind card");
    let mind_forbidden = store
        .withdraw_card_command(WithdrawCardInput {
            command_id: "withdraw-replay-mind".to_string(),
            payload_hash: "hash-mind".to_string(),
            card_id: mind_ids.card_id.clone(),
            created_at_ms: 2_000,
        })
        .expect_err("host command cannot withdraw mind card");
    assert!(matches!(mind_forbidden, StoreError::Forbidden));

    let task_id = entity(950);
    let drone_id = entity(951);
    let drone_ids = ids(124, 125);
    store
        .emit_card(
            &CardAuthorScope::Drone {
                task_id: task_id.clone(),
                drone_id: drone_id.clone(),
            },
            &drone_decision_authoring("Replay drone", &task_id, &drone_id),
            drone_ids.clone(),
            1_000,
        )
        .expect("emit drone card");
    let drone_forbidden = store
        .withdraw_card_command(WithdrawCardInput {
            command_id: "withdraw-replay-drone".to_string(),
            payload_hash: "hash-drone".to_string(),
            card_id: drone_ids.card_id.clone(),
            created_at_ms: 2_000,
        })
        .expect_err("host command cannot withdraw drone card");
    assert!(matches!(drone_forbidden, StoreError::Forbidden));
    store.close_clean().expect("close clean");
}
