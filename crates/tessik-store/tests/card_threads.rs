use std::path::Path;

use rusqlite::{Connection, params};
use tempfile::tempdir;
use tessik_contract::{
    ActorKind, CardActionAuthoring, CardAuthor, CardAuthoring, CardRead, CardReplied,
    CardRepliedWakePayload, CardResolutionResult, CardStatus, CommandResult, EVENT_CARD_READ,
    EVENT_CARD_REPLIED, EventActor, EventPayload, WakeKind, WakePayload, WakeRecipient, WakeStatus,
};
use tessik_core::{CardActionSource, CardAuthorScope, CardIds, DEFAULT_CARD_MESSAGES_LIMIT};
use tessik_store::{
    AnswerCardInput, AuthorReplyCardInput, CardMessagesQuery, EventsQuery, MarkCardReadInput,
    ReplyCardInput, Store, StoreError,
};

const TASK_ID: &str = "0190d8f0-0000-7000-8000-000000000004";
const DRONE_ID: &str = "0190d8f0-0000-7000-8000-000000000005";

fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

fn ids(card: u128, revision: u128) -> CardIds {
    CardIds {
        card_id: entity(card),
        revision_id: entity(revision),
    }
}

fn note_authoring(title: &str, body: &str) -> CardAuthoring {
    CardAuthoring {
        project_id: Some(entity(901)),
        task_id: Some(entity(902)),
        drone_id: None,
        session_id: Some(entity(904)),
        title: title.to_string(),
        body: body.to_string(),
        actions: Vec::new(),
        evidence: None,
    }
}

fn decision_action(id: &str, label: &str, default: bool) -> CardActionAuthoring {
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
        actions: vec![
            decision_action("approve", "Approve", true),
            decision_action("decline", "Decline", false),
        ],
        ..note_authoring(title, body)
    }
}

fn drone_authoring(title: &str, body: &str, task_id: &str, drone_id: &str) -> CardAuthoring {
    CardAuthoring {
        project_id: Some(entity(911)),
        task_id: Some(task_id.to_string()),
        drone_id: Some(drone_id.to_string()),
        session_id: Some(entity(914)),
        title: title.to_string(),
        body: body.to_string(),
        actions: Vec::new(),
        evidence: None,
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

fn all_messages(store: &Store, card_id: &str) -> Vec<String> {
    store
        .card_messages(
            card_id,
            &CardMessagesQuery {
                after: None,
                before: None,
                limit: DEFAULT_CARD_MESSAGES_LIMIT,
            },
        )
        .expect("messages")
        .messages
        .into_iter()
        .map(|message| message.id)
        .collect()
}

fn insert_raw_card(
    conn: &Connection,
    id: &str,
    author: &str,
    status: &str,
    read_at: Option<i64>,
) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO cards (id, project_id, task_id, drone_id, session_id, author, title, status, \
         current_revision_id, actions_json, read_at, answered_at, withdrawn_at, created_at, \
         updated_at) VALUES (?1, NULL, NULL, NULL, NULL, ?2, 'Title', ?3, ?4, \
         '[{\"id\":\"a\",\"label\":\"A\",\"default\":true}]', ?5, NULL, NULL, 10, 10)",
        params![id, author, status, format!("rev-{id}"), read_at],
    )
}

#[test]
fn migration_v6_creates_immutable_card_messages_and_monotonic_read_at_trigger() {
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
    assert_eq!(version, i64::from(tessik_store::SUPPORTED_SCHEMA_VERSION));
    assert_eq!(version, 6);

    let table_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'card_messages'",
            [],
            |row| row.get(0),
        )
        .expect("card_messages table lookup");
    assert_eq!(table_count, 1);

    let mut stmt = conn
        .prepare("PRAGMA index_info(idx_card_messages_thread)")
        .expect("index info");
    let index_columns: Vec<String> = stmt
        .query_map([], |row| row.get(2))
        .expect("index rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("index columns");
    assert_eq!(
        index_columns,
        vec![
            "card_id".to_string(),
            "created_at".to_string(),
            "id".to_string()
        ]
    );

    for trigger in [
        "card_messages_no_update",
        "card_messages_no_delete",
        "cards_read_at_monotonic",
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

    insert_raw_card(&conn, "card-open", "host", "open", None).expect("insert open card");

    // Valid message insert.
    conn.execute(
        "INSERT INTO card_messages (id, card_id, author, body, created_at) \
         VALUES ('message-1', 'card-open', 'host', 'hello', 100)",
        [],
    )
    .expect("insert valid message");

    // Immutability triggers abort update and delete.
    let update_error = conn
        .execute(
            "UPDATE card_messages SET body = 'changed' WHERE id = 'message-1'",
            [],
        )
        .expect_err("message update must abort");
    assert!(
        update_error
            .to_string()
            .contains("card messages are immutable")
    );
    let delete_error = conn
        .execute("DELETE FROM card_messages WHERE id = 'message-1'", [])
        .expect_err("message delete must abort");
    assert!(
        delete_error
            .to_string()
            .contains("card messages are immutable")
    );

    // Body bounds and author checks.
    for (id, author, body) in [
        ("message-empty", "host", ""),
        ("message-space", "host", "   "),
        ("message-tabs", "host", "\t\n "),
        ("message-long", "host", &"a".repeat(8_193)),
        ("message-author", "citizen", "hello"),
    ] {
        assert!(
            conn.execute(
                "INSERT INTO card_messages (id, card_id, author, body, created_at) \
                 VALUES (?1, 'card-open', ?2, ?3, 100)",
                params![id, author, body],
            )
            .is_err(),
            "invalid message must be refused: {id}"
        );
    }
    assert!(
        conn.execute(
            "INSERT INTO card_messages (id, card_id, author, body, created_at) \
             VALUES ('message-exact', 'card-open', 'mind', ?1, 100)",
            params!["a".repeat(8_192)],
        )
        .is_ok()
    );
    assert!(
        conn.execute(
            "INSERT INTO card_messages (id, card_id, author, body, created_at) \
             VALUES ('message-negative-time', 'card-open', 'host', 'hello', -1)",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO card_messages (id, card_id, author, body, created_at) \
             VALUES ('message-missing-card', 'missing-card', 'host', 'hello', 100)",
            [],
        )
        .is_err()
    );

    // Monotonic read_at: first NULL -> value allowed once, then immutable.
    conn.execute("UPDATE cards SET read_at = 100 WHERE id = 'card-open'", [])
        .expect("first read_at set");
    conn.execute("UPDATE cards SET read_at = 100 WHERE id = 'card-open'", [])
        .expect("setting same read_at is a no-op");
    let revert = conn
        .execute("UPDATE cards SET read_at = NULL WHERE id = 'card-open'", [])
        .expect_err("read_at cannot revert to NULL");
    assert!(revert.to_string().contains("card read_at"));
    let change = conn
        .execute("UPDATE cards SET read_at = 200 WHERE id = 'card-open'", [])
        .expect_err("read_at cannot change once set");
    assert!(change.to_string().contains("card read_at"));

    // Terminal cards still allow the single read_at-only update.
    insert_raw_card(&conn, "card-answered", "host", "answered", None)
        .expect("insert answered card");
    conn.execute(
        "UPDATE cards SET read_at = 150 WHERE id = 'card-answered'",
        [],
    )
    .expect("terminal card read_at set");
    let terminal_change = conn
        .execute(
            "UPDATE cards SET read_at = 160 WHERE id = 'card-answered'",
            [],
        )
        .expect_err("terminal read_at cannot change once set");
    assert!(terminal_change.to_string().contains("card read_at"));
    let terminal_title = conn
        .execute(
            "UPDATE cards SET title = 'Changed' WHERE id = 'card-answered'",
            [],
        )
        .expect_err("terminal cards remain frozen except read_at");
    assert!(
        terminal_title
            .to_string()
            .contains("answered or withdrawn cards are immutable")
    );
}

#[test]
fn reply_card_writes_message_event_receipt_and_mind_wake_atomically() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let card_ids = ids(201, 202);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &note_authoring("Mind card", "mind body"),
            card_ids.clone(),
            1_000,
        )
        .expect("emit mind card");

    let body = "Citizen reply body that must stay out of events";
    let input = ReplyCardInput {
        command_id: "reply-command-1".to_string(),
        payload_hash: "reply-payload-hash".to_string(),
        card_id: card_ids.card_id.clone(),
        body: body.to_string(),
        created_at_ms: 2_000,
    };
    let outcome = store.reply_card(input.clone()).expect("reply to card");
    let message_id = match &outcome.result {
        CommandResult::CardReplied(CardReplied {
            card_id,
            message_id,
        }) => {
            assert_eq!(card_id, &card_ids.card_id);
            message_id.clone()
        }
        other => panic!("unexpected command result: {other:?}"),
    };
    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    assert_eq!(event.event_type, EVENT_CARD_REPLIED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, 2_000);
    assert_eq!(
        event.refs.card_id.as_deref(),
        Some(card_ids.card_id.as_str())
    );
    let keys: Vec<&str> = event.payload.fields.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["cardId", "messageId", "status"]);
    assert_eq!(
        event.payload,
        EventPayload::from_card_replied(&card_ids.card_id, &message_id, CardStatus::Open)
    );
    let payload_json = serde_json::to_string(&event.payload).expect("serialize payload");
    assert!(!payload_json.contains(body));
    assert!(!payload_json.contains("Citizen reply"));
    assert!(!payload_json.contains("\"author\""));

    let page = store
        .card_messages(
            &card_ids.card_id,
            &CardMessagesQuery {
                after: None,
                before: None,
                limit: DEFAULT_CARD_MESSAGES_LIMIT,
            },
        )
        .expect("messages");
    assert!(!page.has_more);
    assert_eq!(page.messages.len(), 1);
    let message = &page.messages[0];
    assert_eq!(message.id, message_id);
    assert_eq!(message.card_id, card_ids.card_id);
    assert_eq!(message.author, CardAuthor::Host);
    assert_eq!(message.body, body);
    assert_eq!(message.created_at_ms, 2_000);

    let card = store
        .card_by_id(&card_ids.card_id)
        .expect("read card")
        .expect("card exists");
    assert_eq!(card.status, CardStatus::Open);
    assert_eq!(card.updated_at_ms, 1_000);
    assert_eq!(card.read_at_ms, None);

    let wakes = store.wakes_for_card(&card_ids.card_id).expect("wakes");
    assert_eq!(wakes.len(), 1);
    let wake = &wakes[0];
    assert_eq!(wake.recipient, WakeRecipient::Mind);
    assert_eq!(wake.kind, WakeKind::CardReplied);
    assert_eq!(wake.status, WakeStatus::Pending);
    assert_eq!(
        wake.payload,
        WakePayload::CardReplied(CardRepliedWakePayload {
            card_id: card_ids.card_id.clone(),
            message_id: message_id.clone(),
            author: CardAuthor::Host,
        })
    );
    assert_eq!(
        wake.refs.card_id.as_deref(),
        Some(card_ids.card_id.as_str())
    );

    let events = events_for_card(&store, &card_ids.card_id);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].payload, event.payload);

    // Idempotent replay returns the stored result without new writes.
    let replay = store.reply_card(input.clone()).expect("replay reply");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(table_count(&db, "card_messages"), 1);
    assert_eq!(table_count(&db, "wakes"), 1);
    assert_eq!(table_count(&db, "command_receipts"), 1);

    // Conflicting payload hash is refused without writes.
    let mut conflict = input.clone();
    conflict.payload_hash = "different-hash".to_string();
    assert!(matches!(
        store.reply_card(conflict),
        Err(StoreError::Conflict)
    ));
    assert_eq!(table_count(&db, "card_messages"), 1);
    assert_eq!(table_count(&db, "wakes"), 1);
    assert_eq!(table_count(&db, "command_receipts"), 1);
}

#[test]
fn reply_card_wakes_drone_author_skips_host_author_and_allows_closed_cards() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    // Drone-authored card wakes the Drone recipient with its refs.
    let drone_ids = ids(211, 212);
    store
        .emit_card(
            &CardAuthorScope::Drone {
                task_id: TASK_ID.to_string(),
                drone_id: DRONE_ID.to_string(),
            },
            &drone_authoring("Drone card", "drone body", TASK_ID, DRONE_ID),
            drone_ids.clone(),
            1_000,
        )
        .expect("emit drone card");
    let drone_reply = store
        .reply_card(ReplyCardInput {
            command_id: "drone-reply-command".to_string(),
            payload_hash: "drone-reply-hash".to_string(),
            card_id: drone_ids.card_id.clone(),
            body: "Drone author reply".to_string(),
            created_at_ms: 2_000,
        })
        .expect("reply to drone card");
    let drone_message_id = match &drone_reply.result {
        CommandResult::CardReplied(CardReplied { message_id, .. }) => message_id.clone(),
        other => panic!("unexpected result: {other:?}"),
    };
    let drone_wakes = store.wakes_for_card(&drone_ids.card_id).expect("wakes");
    assert_eq!(drone_wakes.len(), 1);
    assert_eq!(drone_wakes[0].recipient, WakeRecipient::Drone);
    assert_eq!(drone_wakes[0].kind, WakeKind::CardReplied);
    assert_eq!(drone_wakes[0].refs.drone_id.as_deref(), Some(DRONE_ID));
    assert_eq!(
        drone_wakes[0].payload,
        WakePayload::CardReplied(CardRepliedWakePayload {
            card_id: drone_ids.card_id.clone(),
            message_id: drone_message_id,
            author: CardAuthor::Host,
        })
    );

    // Host-authored card gets a message but no wake.
    let host_ids = ids(221, 222);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Host card", "host body"),
            host_ids.clone(),
            1_000,
        )
        .expect("emit host card");
    store
        .reply_card(ReplyCardInput {
            command_id: "host-reply-command".to_string(),
            payload_hash: "host-reply-hash".to_string(),
            card_id: host_ids.card_id.clone(),
            body: "Reply to host card".to_string(),
            created_at_ms: 2_000,
        })
        .expect("reply to host card");
    assert!(
        store
            .wakes_for_card(&host_ids.card_id)
            .expect("host wakes")
            .is_empty()
    );
    assert_eq!(all_messages(&store, &host_ids.card_id).len(), 1);

    // Withdrawn Mind-authored card still accepts replies without changing status.
    let withdrawn_ids = ids(231, 232);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &note_authoring("Withdrawn card", "body"),
            withdrawn_ids.clone(),
            1_000,
        )
        .expect("emit withdrawn target");
    store
        .withdraw_card(&CardAuthorScope::Mind, &withdrawn_ids.card_id, 1_500)
        .expect("withdraw card");
    store
        .reply_card(ReplyCardInput {
            command_id: "withdrawn-reply".to_string(),
            payload_hash: "withdrawn-reply-hash".to_string(),
            card_id: withdrawn_ids.card_id.clone(),
            body: "Reply after withdraw".to_string(),
            created_at_ms: 2_000,
        })
        .expect("reply to withdrawn card");
    let withdrawn = store
        .card_by_id(&withdrawn_ids.card_id)
        .expect("read withdrawn")
        .expect("withdrawn exists");
    assert_eq!(withdrawn.status, CardStatus::Withdrawn);
    assert_eq!(withdrawn.withdrawn_at_ms, Some(1_500));
    assert_eq!(withdrawn.updated_at_ms, 1_500);
    assert_eq!(all_messages(&store, &withdrawn_ids.card_id).len(), 1);

    // Answered Mind-authored card accepts replies, keeps status, and adds a reply wake.
    let answered_ids = ids(241, 242);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &decision_authoring("Answered card", "body"),
            answered_ids.clone(),
            1_000,
        )
        .expect("emit answered target");
    store
        .answer_card(AnswerCardInput {
            command_id: "answer-command".to_string(),
            payload_hash: "answer-hash".to_string(),
            card_id: answered_ids.card_id.clone(),
            action_id: "approve".to_string(),
            answers: Vec::new(),
            source: CardActionSource::HostChrome,
            result: CardResolutionResult::ReplyChoice,
            created_at_ms: 1_800,
        })
        .expect("answer card");
    store
        .reply_card(ReplyCardInput {
            command_id: "answered-reply".to_string(),
            payload_hash: "answered-reply-hash".to_string(),
            card_id: answered_ids.card_id.clone(),
            body: "Reply after answer".to_string(),
            created_at_ms: 2_000,
        })
        .expect("reply to answered card");
    let answered = store
        .card_by_id(&answered_ids.card_id)
        .expect("read answered")
        .expect("answered exists");
    assert_eq!(answered.status, CardStatus::Answered);
    assert_eq!(answered.answered_at_ms, Some(1_800));
    assert_eq!(answered.updated_at_ms, 1_800);
    assert_eq!(all_messages(&store, &answered_ids.card_id).len(), 1);
    let answered_wakes = store.wakes_for_card(&answered_ids.card_id).expect("wakes");
    assert_eq!(
        answered_wakes
            .iter()
            .filter(|wake| wake.kind == WakeKind::CardReplied)
            .count(),
        1
    );
}

#[test]
fn reply_card_validates_body_and_inputs_without_writes() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let card_ids = ids(251, 252);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Card", "body"),
            card_ids.clone(),
            1_000,
        )
        .expect("emit card");

    let base = ReplyCardInput {
        command_id: "command".to_string(),
        payload_hash: "hash".to_string(),
        card_id: card_ids.card_id.clone(),
        body: "body".to_string(),
        created_at_ms: 2_000,
    };
    for body in ["", "   \n\t", &"a".repeat(8_193)] {
        let mut input = base.clone();
        input.body = body.to_string();
        let error = store.reply_card(input).expect_err("invalid body");
        assert!(matches!(error, StoreError::InvalidInput(_)));
    }
    let mut unknown_card = base.clone();
    unknown_card.card_id = entity(999);
    assert!(matches!(
        store.reply_card(unknown_card),
        Err(StoreError::NotFound)
    ));
    for (command_id, payload_hash, card_id, created_at_ms) in [
        ("", "hash", card_ids.card_id.as_str(), 2_000),
        ("command", "", card_ids.card_id.as_str(), 2_000),
        ("command", "hash", "", 2_000),
        ("command", "hash", card_ids.card_id.as_str(), -1),
    ] {
        assert!(matches!(
            store.reply_card(ReplyCardInput {
                command_id: command_id.to_string(),
                payload_hash: payload_hash.to_string(),
                card_id: card_id.to_string(),
                body: "body".to_string(),
                created_at_ms,
            }),
            Err(StoreError::InvalidInput(_))
        ));
    }

    assert_eq!(table_count(&db, "card_messages"), 0);
    assert_eq!(table_count(&db, "command_receipts"), 0);
    assert_eq!(table_count(&db, "wakes"), 0);
}

#[test]
fn mark_card_read_is_set_once_quiet_and_works_on_terminal_cards() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let open_ids = ids(261, 262);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Read card", "body"),
            open_ids.clone(),
            1_000,
        )
        .expect("emit card");

    let first = store
        .mark_card_read(MarkCardReadInput {
            command_id: "read-command-1".to_string(),
            payload_hash: "read-hash-1".to_string(),
            card_id: open_ids.card_id.clone(),
            created_at_ms: 2_000,
        })
        .expect("mark read");
    assert_eq!(
        first.result,
        CommandResult::CardRead(CardRead {
            card_id: open_ids.card_id.clone()
        })
    );
    assert_eq!(first.committed_events.len(), 1);
    let event = &first.committed_events[0];
    assert_eq!(event.event_type, EVENT_CARD_READ);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, 2_000);
    let keys: Vec<&str> = event.payload.fields.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["cardId", "status"]);
    assert_eq!(
        event.payload,
        EventPayload::from_card_read(&open_ids.card_id, CardStatus::Open)
    );
    let card = store
        .card_by_id(&open_ids.card_id)
        .expect("read card")
        .expect("card exists");
    assert_eq!(card.read_at_ms, Some(2_000));
    assert_eq!(card.status, CardStatus::Open);
    assert_eq!(card.updated_at_ms, 1_000);
    assert_eq!(table_count(&db, "command_receipts"), 1);

    // Replaying the same command returns the result with no new event.
    let replay = store
        .mark_card_read(MarkCardReadInput {
            command_id: "read-command-1".to_string(),
            payload_hash: "read-hash-1".to_string(),
            card_id: open_ids.card_id.clone(),
            created_at_ms: 2_000,
        })
        .expect("replay mark read");
    assert_eq!(replay.result, first.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(table_count(&db, "command_receipts"), 1);

    // A new command against an already-read card emits no new event.
    let again = store
        .mark_card_read(MarkCardReadInput {
            command_id: "read-command-2".to_string(),
            payload_hash: "read-hash-2".to_string(),
            card_id: open_ids.card_id.clone(),
            created_at_ms: 3_000,
        })
        .expect("mark read again");
    assert_eq!(again.result, first.result);
    assert!(again.committed_events.is_empty());
    let card = store
        .card_by_id(&open_ids.card_id)
        .expect("read card")
        .expect("card exists");
    assert_eq!(card.read_at_ms, Some(2_000));
    assert_eq!(card.updated_at_ms, 1_000);
    assert_eq!(
        events_for_card(&store, &open_ids.card_id)
            .iter()
            .filter(|event| event.event_type == EVENT_CARD_READ)
            .count(),
        1
    );

    // Conflicting payload hash is refused.
    assert!(matches!(
        store.mark_card_read(MarkCardReadInput {
            command_id: "read-command-2".to_string(),
            payload_hash: "different".to_string(),
            card_id: open_ids.card_id.clone(),
            created_at_ms: 3_000,
        }),
        Err(StoreError::Conflict)
    ));
    assert_eq!(
        store
            .card_by_id(&open_ids.card_id)
            .expect("read card")
            .expect("exists")
            .read_at_ms,
        Some(2_000)
    );

    // Answered and withdrawn cards accept the read_at-only update.
    let answered_ids = ids(271, 272);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &decision_authoring("Answered read", "body"),
            answered_ids.clone(),
            1_000,
        )
        .expect("emit answered card");
    store
        .answer_card(AnswerCardInput {
            command_id: "answer-read-command".to_string(),
            payload_hash: "answer-read-hash".to_string(),
            card_id: answered_ids.card_id.clone(),
            action_id: "approve".to_string(),
            answers: Vec::new(),
            source: CardActionSource::HostChrome,
            result: CardResolutionResult::ReplyChoice,
            created_at_ms: 2_000,
        })
        .expect("answer card");
    let answered_read = store
        .mark_card_read(MarkCardReadInput {
            command_id: "read-answered".to_string(),
            payload_hash: "read-answered-hash".to_string(),
            card_id: answered_ids.card_id.clone(),
            created_at_ms: 3_000,
        })
        .expect("mark answered read");
    assert_eq!(answered_read.committed_events.len(), 1);
    let answered = store
        .card_by_id(&answered_ids.card_id)
        .expect("read answered")
        .expect("answered exists");
    assert_eq!(answered.status, CardStatus::Answered);
    assert_eq!(answered.read_at_ms, Some(3_000));
    assert_eq!(answered.answered_at_ms, Some(2_000));
    assert_eq!(answered.updated_at_ms, 2_000);

    let withdrawn_ids = ids(281, 282);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Withdrawn read", "body"),
            withdrawn_ids.clone(),
            1_000,
        )
        .expect("emit withdrawn card");
    store
        .withdraw_card(&CardAuthorScope::Host, &withdrawn_ids.card_id, 2_000)
        .expect("withdraw card");
    let withdrawn_read = store
        .mark_card_read(MarkCardReadInput {
            command_id: "read-withdrawn".to_string(),
            payload_hash: "read-withdrawn-hash".to_string(),
            card_id: withdrawn_ids.card_id.clone(),
            created_at_ms: 3_000,
        })
        .expect("mark withdrawn read");
    assert_eq!(withdrawn_read.committed_events.len(), 1);
    let withdrawn = store
        .card_by_id(&withdrawn_ids.card_id)
        .expect("read withdrawn")
        .expect("withdrawn exists");
    assert_eq!(withdrawn.status, CardStatus::Withdrawn);
    assert_eq!(withdrawn.read_at_ms, Some(3_000));
    assert_eq!(withdrawn.withdrawn_at_ms, Some(2_000));
    assert_eq!(withdrawn.updated_at_ms, 2_000);

    // Invalid inputs and unknown cards.
    assert!(matches!(
        store.mark_card_read(MarkCardReadInput {
            command_id: "read-unknown".to_string(),
            payload_hash: "hash".to_string(),
            card_id: entity(998),
            created_at_ms: 3_000,
        }),
        Err(StoreError::NotFound)
    ));
    for (command_id, payload_hash, card_id, created_at_ms) in [
        ("", "hash", open_ids.card_id.as_str(), 3_000),
        ("command", "", open_ids.card_id.as_str(), 3_000),
        ("command", "hash", "", 3_000),
        ("command", "hash", open_ids.card_id.as_str(), -1),
    ] {
        assert!(matches!(
            store.mark_card_read(MarkCardReadInput {
                command_id: command_id.to_string(),
                payload_hash: payload_hash.to_string(),
                card_id: card_id.to_string(),
                created_at_ms,
            }),
            Err(StoreError::InvalidInput(_))
        ));
    }
}

#[test]
fn card_messages_orders_pages_and_validates_cursors() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let card_ids = ids(291, 292);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Thread card", "body"),
            card_ids.clone(),
            1_000,
        )
        .expect("emit card");
    let other_ids = ids(293, 294);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Other thread", "body"),
            other_ids.clone(),
            1_000,
        )
        .expect("emit other card");
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("foreign keys");
    for (id, card_id, body, created_at) in [
        ("m1", card_ids.card_id.as_str(), "one", 100),
        ("m2", card_ids.card_id.as_str(), "two", 200),
        ("m3", card_ids.card_id.as_str(), "three", 200),
        ("m4", card_ids.card_id.as_str(), "four", 300),
        ("other-m", other_ids.card_id.as_str(), "other", 200),
    ] {
        conn.execute(
            "INSERT INTO card_messages (id, card_id, author, body, created_at) \
             VALUES (?1, ?2, 'host', ?3, ?4)",
            params![id, card_id, body, created_at],
        )
        .expect("insert message");
    }
    drop(conn);

    let store = Store::open(&db).expect("reopen store");
    assert_eq!(
        all_messages(&store, &card_ids.card_id),
        vec!["m1", "m2", "m3", "m4"]
    );

    let query = |after: Option<&str>, before: Option<&str>, limit: usize| CardMessagesQuery {
        after: after.map(str::to_string),
        before: before.map(str::to_string),
        limit,
    };
    let page = store
        .card_messages(&card_ids.card_id, &query(None, None, 2))
        .expect("first page");
    assert_eq!(
        page.messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2"]
    );
    assert!(page.has_more);

    let page = store
        .card_messages(&card_ids.card_id, &query(Some("m2"), None, 1))
        .expect("after cursor");
    assert_eq!(
        page.messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m3"]
    );
    assert!(page.has_more);

    let page = store
        .card_messages(&card_ids.card_id, &query(Some("m2"), None, 10))
        .expect("after cursor final page");
    assert_eq!(
        page.messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m3", "m4"]
    );
    assert!(!page.has_more);

    let page = store
        .card_messages(&card_ids.card_id, &query(None, Some("m3"), 10))
        .expect("before cursor");
    assert_eq!(
        page.messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2"]
    );
    assert!(!page.has_more);

    let page = store
        .card_messages(&card_ids.card_id, &query(None, Some("m4"), 2))
        .expect("before cursor limited");
    assert_eq!(
        page.messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m1", "m2"]
    );
    assert!(page.has_more);

    let page = store
        .card_messages(&card_ids.card_id, &query(Some("m1"), Some("m4"), 1))
        .expect("after and before");
    assert_eq!(
        page.messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m2"]
    );
    assert!(page.has_more);

    let page = store
        .card_messages(&card_ids.card_id, &query(None, None, 50))
        .expect("all");
    assert_eq!(page.messages.len(), 4);
    assert!(!page.has_more);

    // Unknown cursor, cross-card cursor, zero limit, and unknown card.
    assert!(matches!(
        store.card_messages(&card_ids.card_id, &query(Some("missing"), None, 10)),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.card_messages(&card_ids.card_id, &query(None, Some("missing"), 10)),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.card_messages(&card_ids.card_id, &query(Some("other-m"), None, 10)),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.card_messages(&card_ids.card_id, &query(None, None, 0)),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.card_messages(&entity(997), &query(None, None, 10)),
        Err(StoreError::NotFound)
    ));
}

#[test]
fn author_reply_card_respects_author_scope_and_never_wakes_or_changes_status() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let mind_ids = ids(301, 302);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &note_authoring("Mind card", "body"),
            mind_ids.clone(),
            1_000,
        )
        .expect("emit mind card");
    let outcome = store
        .author_reply_card(AuthorReplyCardInput {
            author: CardAuthorScope::Mind,
            card_id: mind_ids.card_id.clone(),
            body: "Mind reply".to_string(),
            created_at_ms: 2_000,
        })
        .expect("mind author reply");
    let message_id = match &outcome.result {
        CommandResult::CardReplied(CardReplied { message_id, .. }) => message_id.clone(),
        other => panic!("unexpected result: {other:?}"),
    };
    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    assert_eq!(event.event_type, EVENT_CARD_REPLIED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Mind
        }
    );
    assert_eq!(
        event.payload,
        EventPayload::from_card_replied(&mind_ids.card_id, &message_id, CardStatus::Open)
    );
    assert!(
        !serde_json::to_string(&event.payload)
            .expect("serialize")
            .contains("Mind reply")
    );
    let page = store
        .card_messages(
            &mind_ids.card_id,
            &CardMessagesQuery {
                after: None,
                before: None,
                limit: 10,
            },
        )
        .expect("messages");
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].author, CardAuthor::Mind);
    assert_eq!(page.messages[0].body, "Mind reply");
    assert!(
        store
            .wakes_for_card(&mind_ids.card_id)
            .expect("wakes")
            .is_empty()
    );
    let card = store
        .card_by_id(&mind_ids.card_id)
        .expect("card")
        .expect("exists");
    assert_eq!(card.status, CardStatus::Open);
    assert_eq!(card.updated_at_ms, 1_000);
    assert_eq!(table_count(&db, "command_receipts"), 0);

    // Closed Mind-authored card accepts an author reply with no status change.
    let closed_ids = ids(311, 312);
    store
        .emit_card(
            &CardAuthorScope::Mind,
            &note_authoring("Closed Mind card", "body"),
            closed_ids.clone(),
            1_000,
        )
        .expect("emit closed card");
    store
        .withdraw_card(&CardAuthorScope::Mind, &closed_ids.card_id, 1_500)
        .expect("withdraw card");
    let closed_reply = store
        .author_reply_card(AuthorReplyCardInput {
            author: CardAuthorScope::Mind,
            card_id: closed_ids.card_id.clone(),
            body: "After close".to_string(),
            created_at_ms: 2_000,
        })
        .expect("closed author reply");
    assert_eq!(closed_reply.committed_events.len(), 1);
    let closed = store
        .card_by_id(&closed_ids.card_id)
        .expect("closed card")
        .expect("exists");
    assert_eq!(closed.status, CardStatus::Withdrawn);
    assert_eq!(closed.withdrawn_at_ms, Some(1_500));
    assert_eq!(closed.updated_at_ms, 1_500);
    assert!(
        store
            .wakes_for_card(&closed_ids.card_id)
            .expect("wakes")
            .is_empty()
    );

    // Drone-authored card requires matching Drone scope.
    let drone_ids = ids(321, 322);
    store
        .emit_card(
            &CardAuthorScope::Drone {
                task_id: TASK_ID.to_string(),
                drone_id: DRONE_ID.to_string(),
            },
            &drone_authoring("Drone card", "body", TASK_ID, DRONE_ID),
            drone_ids.clone(),
            1_000,
        )
        .expect("emit drone card");
    let drone_reply = store
        .author_reply_card(AuthorReplyCardInput {
            author: CardAuthorScope::Drone {
                task_id: TASK_ID.to_string(),
                drone_id: DRONE_ID.to_string(),
            },
            card_id: drone_ids.card_id.clone(),
            body: "Drone reply".to_string(),
            created_at_ms: 2_000,
        })
        .expect("drone author reply");
    assert_eq!(
        drone_reply.committed_events[0].actor,
        EventActor {
            kind: ActorKind::Drone
        }
    );
    let drone_messages = store
        .card_messages(
            &drone_ids.card_id,
            &CardMessagesQuery {
                after: None,
                before: None,
                limit: 10,
            },
        )
        .expect("drone messages");
    assert_eq!(drone_messages.messages[0].author, CardAuthor::Drone);
    assert!(
        store
            .wakes_for_card(&drone_ids.card_id)
            .expect("wakes")
            .is_empty()
    );

    let mismatched_reply = store
        .author_reply_card(AuthorReplyCardInput {
            author: CardAuthorScope::Drone {
                task_id: TASK_ID.to_string(),
                drone_id: "0190d8f0-0000-7000-8000-000000000099".to_string(),
            },
            card_id: drone_ids.card_id.clone(),
            body: "Mismatch".to_string(),
            created_at_ms: 2_500,
        })
        .expect_err("mismatched drone scope must be refused");
    assert!(matches!(mismatched_reply, StoreError::Forbidden));
    let wrong_author = store
        .author_reply_card(AuthorReplyCardInput {
            author: CardAuthorScope::Mind,
            card_id: drone_ids.card_id.clone(),
            body: "Wrong author".to_string(),
            created_at_ms: 2_500,
        })
        .expect_err("non-author must be refused");
    assert!(matches!(wrong_author, StoreError::Forbidden));
    let host_scope = store
        .author_reply_card(AuthorReplyCardInput {
            author: CardAuthorScope::Host,
            card_id: drone_ids.card_id.clone(),
            body: "Host scope".to_string(),
            created_at_ms: 2_500,
        })
        .expect_err("host scope is not an agent author reply");
    assert!(matches!(host_scope, StoreError::Forbidden));

    // Invalid body and unknown card.
    assert!(matches!(
        store.author_reply_card(AuthorReplyCardInput {
            author: CardAuthorScope::Mind,
            card_id: mind_ids.card_id.clone(),
            body: "   ".to_string(),
            created_at_ms: 2_500,
        }),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.author_reply_card(AuthorReplyCardInput {
            author: CardAuthorScope::Mind,
            card_id: entity(996),
            body: "body".to_string(),
            created_at_ms: 2_500,
        }),
        Err(StoreError::NotFound)
    ));

    let mind_messages = store
        .card_messages(
            &mind_ids.card_id,
            &CardMessagesQuery {
                after: None,
                before: None,
                limit: 10,
            },
        )
        .expect("mind messages");
    assert_eq!(mind_messages.messages.len(), 1);
    let drone_messages = store
        .card_messages(
            &drone_ids.card_id,
            &CardMessagesQuery {
                after: None,
                before: None,
                limit: 10,
            },
        )
        .expect("drone messages after failures");
    assert_eq!(drone_messages.messages.len(), 1);
}
