use rusqlite::{Connection, params};
use tempfile::tempdir;
use tessik_contract::{
    ActorKind, CardAction, CardActionAuthoring, CardAuthor, CardAuthoring, CardCheck,
    CardCheckAuthoring, CardCreatedPayload, CardEffect, CardEffectRetryTurn, CardEvidence,
    CardEvidenceAuthoring, CardPicture, CardPictureAuthoring, CardPictures, CardPicturesAuthoring,
    CardStatus, CheckStatus, EVENT_CARD_CREATED, EventActor, EventPayload, EventRefs,
};
use tessik_core::{CardAuthorScope, CardIds, CardValidationError};
use tessik_store::{
    EventsQuery, SUPPORTED_SCHEMA_VERSION, Store, StoreError, StoredCard, StoredCardRevision,
};

const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
const MEDIA_SCRIPT_BODY: &str = "<p>Choose wisely</p>\n<img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=\">\n<script>\r\nconst label = \"ready\";\r\nconsole.log(label);\r\n</script>";
const MEDIA_SCRIPT_SHA256: &str =
    "5a6c568ce5886f1f2e224134018a72614e6d41802b3c27918de837cebe710c9f";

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

fn note_authoring(title: &str, body: &str) -> CardAuthoring {
    CardAuthoring {
        project_id: None,
        task_id: None,
        drone_id: None,
        session_id: None,
        title: title.to_string(),
        body: body.to_string(),
        actions: Vec::new(),
        evidence: None,
    }
}

fn decision_action(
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

fn host_decision_authoring(title: &str, body: &str) -> CardAuthoring {
    CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: None,
        session_id: Some(entity(103)),
        title: title.to_string(),
        body: body.to_string(),
        actions: vec![
            decision_action(
                "approve",
                "Approve",
                Some(true),
                Some(false),
                Some(false),
                Some(retry_turn_effect()),
            ),
            decision_action(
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

fn evidence_authoring(what_changed: &str) -> CardEvidenceAuthoring {
    CardEvidenceAuthoring {
        what_changed: what_changed.to_string(),
        verified: "cargo test -p tessik-store".to_string(),
        risk: "Low risk: store-only change".to_string(),
        not_done: "No deployment".to_string(),
        pictures: CardPicturesAuthoring {
            before: vec![CardPictureAuthoring {
                artifact_id: entity(701),
                caption: "Before".to_string(),
                alt: "Before screenshot".to_string(),
                is_new: None,
            }],
            after: vec![CardPictureAuthoring {
                artifact_id: entity(702),
                caption: "After".to_string(),
                alt: "After screenshot".to_string(),
                is_new: Some(true),
            }],
        },
        checks: vec![CardCheckAuthoring {
            name: "cargo test -p tessik-store".to_string(),
            status: CheckStatus::Passed,
            summary: Some("all store tests passed".to_string()),
            log_artifact_id: Some(entity(703)),
        }],
    }
}

fn expected_evidence(what_changed: &str) -> CardEvidence {
    CardEvidence {
        what_changed: what_changed.to_string(),
        verified: "cargo test -p tessik-store".to_string(),
        risk: "Low risk: store-only change".to_string(),
        not_done: "No deployment".to_string(),
        pictures: CardPictures {
            before: vec![CardPicture {
                artifact_id: entity(701),
                caption: "Before".to_string(),
                alt: "Before screenshot".to_string(),
                is_new: None,
            }],
            after: vec![CardPicture {
                artifact_id: entity(702),
                caption: "After".to_string(),
                alt: "After screenshot".to_string(),
                is_new: Some(true),
            }],
        },
        checks: vec![CardCheck {
            name: "cargo test -p tessik-store".to_string(),
            status: CheckStatus::Passed,
            summary: Some("all store tests passed".to_string()),
            log_artifact_id: Some(entity(703)),
        }],
    }
}

fn drone_decision_authoring(
    title: &str,
    body: &str,
    task_id: &str,
    drone_id: &str,
) -> CardAuthoring {
    CardAuthoring {
        project_id: Some(entity(301)),
        task_id: Some(task_id.to_string()),
        drone_id: Some(drone_id.to_string()),
        session_id: Some(entity(304)),
        title: title.to_string(),
        body: body.to_string(),
        actions: vec![
            decision_action("approve", "Approve", Some(true), None, None, None),
            decision_action(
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

struct RawCard<'a> {
    id: &'a str,
    author: &'a str,
    title: &'a str,
    status: &'a str,
    revision_id: &'a str,
    actions_json: &'a str,
    read_at: Option<i64>,
    answered_at: Option<i64>,
    withdrawn_at: Option<i64>,
    created_at: i64,
    updated_at: i64,
}

impl<'a> Default for RawCard<'a> {
    fn default() -> Self {
        Self {
            id: "",
            author: "host",
            title: "Title",
            status: "open",
            revision_id: "",
            actions_json: "[]",
            read_at: None,
            answered_at: None,
            withdrawn_at: None,
            created_at: 100,
            updated_at: 100,
        }
    }
}

fn insert_card_raw(conn: &Connection, card: RawCard<'_>) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO cards (id, project_id, task_id, drone_id, session_id, author, title, status, \
         current_revision_id, actions_json, read_at, answered_at, withdrawn_at, created_at, \
         updated_at) VALUES (?1, NULL, NULL, NULL, NULL, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            card.id,
            card.author,
            card.title,
            card.status,
            card.revision_id,
            card.actions_json,
            card.read_at,
            card.answered_at,
            card.withdrawn_at,
            card.created_at,
            card.updated_at,
        ],
    )
}

fn insert_revision_raw(
    conn: &Connection,
    revision_id: &str,
    card_id: &str,
    body: &str,
    sha256: &str,
    revision_number: i64,
    created_at: i64,
) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO card_revisions (revision_id, card_id, body, sha256, revision_number, \
         created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            revision_id,
            card_id,
            body,
            sha256,
            revision_number,
            created_at
        ],
    )
}

#[test]
fn emit_card_with_evidence_persists_through_card_by_id_snapshot_and_compact_events() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let mut authoring = host_decision_authoring("Evidence card", "hello");
    authoring.evidence = Some(evidence_authoring("Store evidence"));
    let card_ids = ids(130, 131);
    let outcome = store
        .emit_card(
            &CardAuthorScope::Host,
            &authoring,
            card_ids.clone(),
            1_700_000_000_000i64,
        )
        .expect("emit evidence card");
    let expected = expected_evidence("Store evidence");

    assert_eq!(outcome.card.evidence, Some(expected.clone()));
    assert_eq!(
        store
            .card_by_id(&card_ids.card_id)
            .expect("read card by id"),
        Some(outcome.card.clone())
    );
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.cards, vec![outcome.card.clone()]);

    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    let keys: Vec<&str> = event.payload.fields.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["cardId", "revisionId", "status", "title"]);
    let payload_json = serde_json::to_string(&event.payload).expect("serialize payload");
    assert!(!event.payload.fields.contains_key("evidence"));
    assert!(!payload_json.contains("Store evidence"));
    assert!(!payload_json.contains("Low risk"));
    assert!(!payload_json.contains("No deployment"));
    assert!(!payload_json.contains(&entity(701)));
    assert!(!payload_json.contains(&entity(702)));
    assert!(!payload_json.contains(&entity(703)));
    assert!(!payload_json.contains("cargo test -p tessik-store"));
    assert!(!payload_json.contains("hello"));
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    let stored_json: Option<String> = conn
        .query_row(
            "SELECT evidence_json FROM cards WHERE id = ?1",
            params![card_ids.card_id],
            |row| row.get(0),
        )
        .expect("stored evidence json");
    assert_eq!(
        stored_json,
        Some(serde_json::to_string(&expected).expect("serialize expected evidence"))
    );
    drop(conn);

    let reopened = Store::open(&db).expect("reopen store");
    assert_eq!(
        reopened
            .card_by_id(&card_ids.card_id)
            .expect("reopened card"),
        Some(outcome.card.clone())
    );
    assert_eq!(
        reopened.snapshot().expect("reopened snapshot").cards,
        vec![outcome.card]
    );
    reopened.close_clean().expect("close reopened");
}

#[test]
fn schema_v6_adds_validated_evidence_column_and_refreshes_terminal_freeze_trigger() {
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

    let column_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('cards') WHERE name = 'evidence_json'",
            [],
            |row| row.get(0),
        )
        .expect("evidence column lookup");
    assert_eq!(column_count, 1);
    let column: (String, i64, i64) = conn
        .query_row(
            "SELECT type, \"notnull\", pk FROM pragma_table_info('cards') \
             WHERE name = 'evidence_json'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("evidence column shape");
    assert_eq!(column, ("TEXT".to_string(), 0, 0));

    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "evidence-card",
                revision_id: "rev-evidence",
                ..Default::default()
            },
        )
        .is_ok()
    );
    for invalid in ["not-json", "[]", "\"text\"", "1"] {
        let result = conn.execute(
            "UPDATE cards SET evidence_json = ?1 WHERE id = 'evidence-card'",
            params![invalid],
        );
        assert!(
            result.is_err(),
            "invalid evidence JSON must be refused: {invalid}"
        );
    }
    assert!(
        conn.execute(
            "UPDATE cards SET evidence_json = NULL WHERE id = 'evidence-card'",
            [],
        )
        .is_ok()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET evidence_json = '{}' WHERE id = 'evidence-card'",
            [],
        )
        .is_ok()
    );

    let decision_actions = "[{\"id\":\"a\",\"label\":\"A\",\"default\":true}]";
    for (card_id, revision_id) in [
        ("answered-evidence", "rev-answered-evidence"),
        ("withdrawn-evidence", "rev-withdrawn-evidence"),
    ] {
        assert!(
            insert_card_raw(
                &conn,
                RawCard {
                    id: card_id,
                    revision_id,
                    actions_json: decision_actions,
                    ..Default::default()
                },
            )
            .is_ok()
        );
        assert!(
            conn.execute(
                "UPDATE cards SET evidence_json = '{\"whatChanged\":\"before\"}' WHERE id = ?1",
                params![card_id],
            )
            .is_ok()
        );
    }
    assert!(
        conn.execute(
            "UPDATE cards SET status = 'answered', answered_at = 110, updated_at = 110 \
             WHERE id = 'answered-evidence'",
            [],
        )
        .is_ok()
    );
    assert!(
        conn.execute(
            "UPDATE cards SET status = 'withdrawn', withdrawn_at = 110, updated_at = 110 \
             WHERE id = 'withdrawn-evidence'",
            [],
        )
        .is_ok()
    );
    for card_id in ["answered-evidence", "withdrawn-evidence"] {
        let error = conn
            .execute(
                "UPDATE cards SET evidence_json = '{\"whatChanged\":\"after\"}' WHERE id = ?1",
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
fn migration_v2_schema_enforces_cards_constraints_and_revision_immutability() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable foreign keys");

    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));

    for table in ["cards", "card_revisions"] {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table],
                |row| row.get(0),
            )
            .expect("table lookup");
        assert_eq!(count, 1, "missing table {table}");
    }

    let fk: (String, String, String, String, String) = conn
        .query_row(
            "SELECT \"table\", \"from\", \"to\", on_delete, on_update \
             FROM pragma_foreign_key_list('card_revisions')",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .expect("card_revisions foreign key");
    assert_eq!(
        fk,
        (
            "cards".to_string(),
            "card_id".to_string(),
            "id".to_string(),
            "RESTRICT".to_string(),
            "RESTRICT".to_string(),
        )
    );

    let index_columns: Vec<String> = {
        let mut stmt = conn
            .prepare("PRAGMA index_info(idx_card_revisions_card)")
            .expect("index info");
        stmt.query_map([], |row| row.get(2))
            .expect("index rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("index columns")
    };
    assert_eq!(index_columns, vec!["card_id".to_string()]);

    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-1",
                revision_id: "rev-1",
                ..Default::default()
            },
        )
        .is_ok()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-bad-author",
                author: "agent",
                revision_id: "rev-x",
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-bad-status",
                status: "draft",
                revision_id: "rev-x",
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-empty-title",
                title: "",
                revision_id: "rev-x",
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-bad-json",
                revision_id: "rev-x",
                actions_json: "not-json",
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-object-actions",
                revision_id: "rev-x",
                actions_json: "{}",
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-negative-read",
                revision_id: "rev-x",
                read_at: Some(-1),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-negative-answered",
                revision_id: "rev-x",
                answered_at: Some(-1),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-negative-withdrawn",
                revision_id: "rev-x",
                withdrawn_at: Some(-1),
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-negative-created",
                revision_id: "rev-x",
                created_at: -1,
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-updated-before-created",
                revision_id: "rev-x",
                updated_at: 99,
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-note-answered",
                title: "Note",
                status: "answered",
                revision_id: "rev-x",
                answered_at: Some(110),
                updated_at: 110,
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-note-answered-at",
                title: "Note",
                revision_id: "rev-x",
                answered_at: Some(110),
                updated_at: 110,
                ..Default::default()
            },
        )
        .is_err()
    );
    assert!(
        insert_card_raw(
            &conn,
            RawCard {
                id: "card-3",
                title: "Decision",
                status: "answered",
                revision_id: "rev-3",
                actions_json: "[{\"id\":\"a\",\"label\":\"A\",\"default\":true}]",
                read_at: Some(105),
                answered_at: Some(110),
                updated_at: 110,
                ..Default::default()
            },
        )
        .is_ok()
    );

    let sha = "a".repeat(64);
    assert!(insert_revision_raw(&conn, "rev-1", "card-1", "hello", &sha, 1, 100).is_ok());
    assert!(insert_revision_raw(&conn, "rev-1", "card-1", "hello", &sha, 1, 100).is_err());
    assert!(insert_revision_raw(&conn, "rev-2", "card-1", "hello", &sha, 1, 100).is_err());
    assert!(insert_revision_raw(&conn, "rev-3", "card-1", "hello", "short", 2, 100).is_err());
    assert!(insert_revision_raw(&conn, "rev-4", "card-1", "hello", &sha, 0, 100).is_err());
    assert!(insert_revision_raw(&conn, "rev-5", "card-1", "hello", &sha, 2, -1).is_err());
    assert!(insert_revision_raw(&conn, "rev-6", "missing-card", "hello", &sha, 1, 100).is_err());
    assert!(
        conn.execute(
            "UPDATE card_revisions SET body = 'changed' WHERE revision_id = 'rev-1'",
            [],
        )
        .is_err()
    );
    assert!(
        conn.execute("DELETE FROM card_revisions WHERE revision_id = 'rev-1'", [])
            .is_err()
    );
    assert!(
        conn.execute("DELETE FROM cards WHERE id = 'card-1'", [])
            .is_err()
    );
    let stored_body: String = conn
        .query_row(
            "SELECT body FROM card_revisions WHERE revision_id = 'rev-1'",
            [],
            |row| row.get(0),
        )
        .expect("revision still present");
    assert_eq!(stored_body, "hello");
    drop(conn);

    let reopened = Store::open(&db).expect("reopen after constraints");
    assert_eq!(
        reopened
            .card_revision("card-1", "rev-1")
            .expect("read immutable revision"),
        Some(StoredCardRevision {
            revision_id: "rev-1".to_string(),
            card_id: "card-1".to_string(),
            body: "hello".to_string(),
            sha256: sha,
            revision_number: 1,
            created_at_ms: 100,
        })
    );
    reopened.close_clean().expect("close reopened");
}

#[test]
fn emit_card_host_decision_creates_card_revision_and_compact_event() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let authoring = host_decision_authoring("Ship it", "hello");
    let card_ids = ids(1, 2);
    let created_at_ms = 1_700_000_000_000i64;
    let outcome = store
        .emit_card(
            &CardAuthorScope::Host,
            &authoring,
            card_ids.clone(),
            created_at_ms,
        )
        .expect("emit card");

    let expected_actions = vec![
        CardAction {
            id: "approve".to_string(),
            label: "Approve".to_string(),
            default: Some(true),
            danger: Some(false),
            declines: Some(false),
            effect: Some(retry_turn_effect()),
        },
        CardAction {
            id: "decline".to_string(),
            label: "Decline".to_string(),
            default: Some(false),
            danger: Some(true),
            declines: Some(true),
            effect: None,
        },
    ];
    assert_eq!(
        outcome.card,
        StoredCard {
            id: card_ids.card_id.clone(),
            project_id: Some(entity(101)),
            task_id: Some(entity(102)),
            drone_id: None,
            session_id: Some(entity(103)),
            author: CardAuthor::Host,
            title: "Ship it".to_string(),
            status: CardStatus::Open,
            current_revision_id: card_ids.revision_id.clone(),
            actions: expected_actions,
            evidence: None,
            read_at_ms: None,
            answered_at_ms: None,
            withdrawn_at_ms: None,
            created_at_ms,
            updated_at_ms: created_at_ms,
        }
    );
    assert_eq!(
        outcome.revision,
        StoredCardRevision {
            revision_id: card_ids.revision_id.clone(),
            card_id: card_ids.card_id.clone(),
            body: "hello".to_string(),
            sha256: HELLO_SHA256.to_string(),
            revision_number: 1,
            created_at_ms,
        }
    );

    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    assert_eq!(event.seq, 1);
    assert_eq!(event.event_type, EVENT_CARD_CREATED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, created_at_ms);
    assert_eq!(
        event.refs,
        EventRefs {
            project_id: Some(entity(101)),
            task_id: Some(entity(102)),
            drone_id: None,
            card_id: Some(card_ids.card_id.clone()),
            session_id: Some(entity(103)),
            repo_id: None,
        }
    );
    assert_eq!(
        event.payload,
        EventPayload::from_card_created(&CardCreatedPayload {
            card_id: card_ids.card_id.clone(),
            revision_id: card_ids.revision_id.clone(),
            title: "Ship it".to_string(),
            status: CardStatus::Open,
        })
    );
    let keys: Vec<&str> = event.payload.fields.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["cardId", "revisionId", "status", "title"]);
    assert!(!event.payload.fields.contains_key("body"));
    assert!(!event.payload.fields.contains_key("actions"));
    assert!(!event.payload.fields.contains_key("evidence"));
    let payload_json = serde_json::to_string(&event.payload).expect("serialize payload");
    assert!(!payload_json.contains("hello"));
    assert!(!payload_json.contains("approve"));

    let events = store
        .events(&EventsQuery {
            card_id: Some(card_ids.card_id.clone()),
            limit: 100,
            ..Default::default()
        })
        .expect("events by card");
    assert_eq!(events, outcome.committed_events);

    assert_eq!(
        store
            .card_by_id(&card_ids.card_id)
            .expect("read card by id"),
        Some(outcome.card.clone())
    );
    assert_eq!(
        store
            .card_revision(&card_ids.card_id, &card_ids.revision_id)
            .expect("read revision"),
        Some(outcome.revision.clone())
    );
    assert_eq!(
        store.card_by_id(&entity(999)).expect("missing card by id"),
        None
    );
    assert_eq!(
        store
            .card_revision(&card_ids.card_id, "missing")
            .expect("missing revision id"),
        None
    );
    assert_eq!(
        store
            .card_revision(&entity(998), &card_ids.revision_id)
            .expect("revision card mismatch"),
        None
    );

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 1);
    assert_eq!(snapshot.cards, vec![outcome.card.clone()]);
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    let stored_evidence: Option<String> = conn
        .query_row(
            "SELECT evidence_json FROM cards WHERE id = ?1",
            params![card_ids.card_id],
            |row| row.get(0),
        )
        .expect("stored evidence json");
    assert_eq!(stored_evidence, None);
    drop(conn);

    let reopened = Store::open(&db).expect("reopen store");
    assert_eq!(
        reopened
            .card_by_id(&card_ids.card_id)
            .expect("reopened card"),
        Some(outcome.card.clone())
    );
    assert_eq!(
        reopened
            .card_revision(&card_ids.card_id, &card_ids.revision_id)
            .expect("reopened revision"),
        Some(outcome.revision.clone())
    );
    assert_eq!(
        reopened
            .events(&EventsQuery {
                card_id: Some(card_ids.card_id.clone()),
                limit: 100,
                ..Default::default()
            })
            .expect("reopened events"),
        outcome.committed_events
    );
    let reopened_snapshot = reopened.snapshot().expect("reopened snapshot");
    assert_eq!(reopened_snapshot.seq, snapshot.seq);
    assert_eq!(reopened_snapshot.cards, snapshot.cards);
    reopened.close_clean().expect("close reopened");
}

#[test]
fn emit_card_preserves_media_and_crlf_script_body_verbatim() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let authoring = note_authoring("Scripted image", MEDIA_SCRIPT_BODY);
    let card_ids = ids(301, 302);
    let created_at_ms = 1_797_439_830_617i64;
    let outcome = store
        .emit_card(
            &CardAuthorScope::Host,
            &authoring,
            card_ids.clone(),
            created_at_ms,
        )
        .expect("emit card with media and inline script");

    assert_eq!(
        outcome.revision.body.as_bytes(),
        MEDIA_SCRIPT_BODY.as_bytes(),
        "emitted revision body must be byte-for-byte verbatim"
    );
    assert!(
        outcome.revision.body.contains("\r\n"),
        "CRLF must be preserved"
    );
    assert_eq!(outcome.revision.sha256, MEDIA_SCRIPT_SHA256);
    assert_eq!(outcome.revision.revision_id, card_ids.revision_id);
    assert_eq!(outcome.revision.card_id, card_ids.card_id);
    assert_eq!(outcome.revision.created_at_ms, created_at_ms);

    assert_eq!(
        store
            .card_revision(&card_ids.card_id, &card_ids.revision_id)
            .expect("read revision"),
        Some(outcome.revision.clone())
    );
    store.close_clean().expect("close clean");

    let reopened = Store::open(&db).expect("reopen store");
    let stored = reopened
        .card_revision(&card_ids.card_id, &card_ids.revision_id)
        .expect("reopened revision")
        .expect("revision present");
    assert_eq!(stored.body.as_bytes(), MEDIA_SCRIPT_BODY.as_bytes());
    assert_eq!(stored.sha256, MEDIA_SCRIPT_SHA256);
    reopened.close_clean().expect("close reopened");
}

#[test]
fn emit_card_mind_note_and_drone_scoped_card_preserve_author_and_refs() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let mut mind_authoring = note_authoring("Mind note", "hello");
    mind_authoring.project_id = Some(entity(201));
    let mind_ids = ids(3, 4);
    let mind = store
        .emit_card(
            &CardAuthorScope::Mind,
            &mind_authoring,
            mind_ids.clone(),
            1_000,
        )
        .expect("emit mind note");
    assert_eq!(mind.card.author, CardAuthor::Mind);
    assert_eq!(mind.card.project_id, Some(entity(201)));
    assert_eq!(mind.card.task_id, None);
    assert_eq!(mind.card.drone_id, None);
    assert_eq!(mind.card.session_id, None);
    assert_eq!(mind.card.status, CardStatus::Open);
    assert!(mind.card.actions.is_empty());
    assert_eq!(mind.revision.revision_number, 1);
    assert_eq!(mind.revision.sha256, HELLO_SHA256);
    assert_eq!(mind.committed_events.len(), 1);
    assert_eq!(
        mind.committed_events[0].actor,
        EventActor {
            kind: ActorKind::Mind
        }
    );
    assert_eq!(mind.committed_events[0].seq, 1);
    assert_eq!(
        mind.committed_events[0].refs.card_id,
        Some(mind_ids.card_id.clone())
    );
    assert_eq!(mind.committed_events[0].payload.fields["status"], "open");

    let task_id = entity(302);
    let drone_id = entity(303);
    let drone_authoring = drone_decision_authoring("Drone question", "hello", &task_id, &drone_id);
    let drone_ids = ids(5, 6);
    let drone = store
        .emit_card(
            &CardAuthorScope::Drone {
                task_id: task_id.clone(),
                drone_id: drone_id.clone(),
            },
            &drone_authoring,
            drone_ids.clone(),
            2_000,
        )
        .expect("emit drone card");
    assert_eq!(drone.card.author, CardAuthor::Drone);
    assert_eq!(drone.card.project_id, Some(entity(301)));
    assert_eq!(drone.card.task_id, Some(task_id.clone()));
    assert_eq!(drone.card.drone_id, Some(drone_id.clone()));
    assert_eq!(drone.card.session_id, Some(entity(304)));
    assert_eq!(drone.card.actions.len(), 2);
    assert_eq!(drone.committed_events.len(), 1);
    assert_eq!(drone.committed_events[0].seq, 2);
    assert_eq!(
        drone.committed_events[0].actor,
        EventActor {
            kind: ActorKind::Drone
        }
    );
    assert_eq!(
        drone.committed_events[0].refs,
        EventRefs {
            project_id: Some(entity(301)),
            task_id: Some(task_id.clone()),
            drone_id: Some(drone_id.clone()),
            card_id: Some(drone_ids.card_id.clone()),
            session_id: Some(entity(304)),
            repo_id: None,
        }
    );

    assert_eq!(
        store.card_by_id(&mind_ids.card_id).expect("mind card"),
        Some(mind.card.clone())
    );
    assert_eq!(
        store.card_by_id(&drone_ids.card_id).expect("drone card"),
        Some(drone.card.clone())
    );
    store.close_clean().expect("close clean");
}

#[test]
fn emit_card_failures_roll_back_without_partial_rows_or_seq_advance() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let baseline_ids = ids(10, 11);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Baseline", "hello"),
            baseline_ids.clone(),
            1_000,
        )
        .expect("baseline card");
    let baseline = store
        .card_by_id(&baseline_ids.card_id)
        .expect("baseline")
        .expect("present");
    let baseline_events = store
        .events(&EventsQuery {
            limit: 100,
            ..Default::default()
        })
        .expect("baseline events");
    assert_eq!(baseline_events.len(), 1);
    assert_eq!(baseline_events[0].seq, 1);

    let assert_unchanged = |store: &Store| {
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.seq, 1);
        assert_eq!(snapshot.cards, vec![baseline.clone()]);
        let events = store
            .events(&EventsQuery {
                limit: 100,
                ..Default::default()
            })
            .expect("events");
        assert_eq!(events, baseline_events);
    };

    let duplicate_card = store.emit_card(
        &CardAuthorScope::Host,
        &note_authoring("Duplicate card", "hello"),
        CardIds {
            card_id: baseline_ids.card_id.clone(),
            revision_id: entity(12),
        },
        2_000,
    );
    assert!(matches!(duplicate_card, Err(StoreError::Conflict)));
    assert_unchanged(&store);
    assert_eq!(
        store
            .card_revision(&baseline_ids.card_id, &entity(12))
            .expect("revision"),
        None
    );

    let duplicate_revision = store.emit_card(
        &CardAuthorScope::Host,
        &note_authoring("Duplicate revision", "hello"),
        CardIds {
            card_id: entity(13),
            revision_id: baseline_ids.revision_id.clone(),
        },
        3_000,
    );
    assert!(matches!(duplicate_revision, Err(StoreError::Conflict)));
    assert_unchanged(&store);
    assert_eq!(
        store.card_by_id(&entity(13)).expect("no partial card"),
        None
    );

    let duplicate_both = store.emit_card(
        &CardAuthorScope::Host,
        &note_authoring("Duplicate both", "hello"),
        baseline_ids.clone(),
        4_000,
    );
    assert!(matches!(duplicate_both, Err(StoreError::Conflict)));
    assert_unchanged(&store);

    let admin = Connection::open(&db).expect("admin connection");
    admin
        .execute_batch(
            "PRAGMA busy_timeout = 5000;
             CREATE TRIGGER fail_card_created_event
             BEFORE INSERT ON events
             WHEN NEW.type = 'card_created'
             BEGIN
                 SELECT RAISE(ABORT, 'forced event failure');
             END;",
        )
        .expect("install failure trigger");
    let forced = store.emit_card(
        &CardAuthorScope::Host,
        &note_authoring("Forced failure", "hello"),
        ids(14, 15),
        5_000,
    );
    assert!(matches!(forced, Err(StoreError::Conflict)));
    assert_unchanged(&store);
    assert_eq!(store.card_by_id(&entity(14)).expect("no card"), None);
    assert_eq!(
        store
            .card_revision(&entity(14), &entity(15))
            .expect("no revision"),
        None
    );
    admin
        .execute_batch("DROP TRIGGER fail_card_created_event;")
        .expect("drop trigger");
    drop(admin);

    let empty_title = store.emit_card(
        &CardAuthorScope::Host,
        &note_authoring("   ", "body"),
        ids(20, 21),
        1_000,
    );
    match empty_title {
        Err(StoreError::InvalidInput(message)) => {
            assert_eq!(message, CardValidationError::EmptyTitle.message());
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_unchanged(&store);

    let invalid_ids = store.emit_card(
        &CardAuthorScope::Host,
        &note_authoring("Title", "body"),
        CardIds {
            card_id: "not-a-uuid".to_string(),
            revision_id: entity(22),
        },
        1_000,
    );
    match invalid_ids {
        Err(StoreError::InvalidInput(message)) => {
            assert_eq!(message, CardValidationError::InvalidIds.message());
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_unchanged(&store);

    let negative_time = store.emit_card(
        &CardAuthorScope::Host,
        &note_authoring("Title", "body"),
        ids(23, 24),
        -1,
    );
    match negative_time {
        Err(StoreError::InvalidInput(message)) => {
            assert_eq!(message, CardValidationError::InvalidTimestamp.message());
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_unchanged(&store);

    let mut bad_decision = note_authoring("Decision", "body");
    bad_decision.actions = vec![decision_action("a", "A", Some(false), None, None, None)];
    let invalid_default =
        store.emit_card(&CardAuthorScope::Host, &bad_decision, ids(25, 26), 1_000);
    match invalid_default {
        Err(StoreError::InvalidInput(message)) => {
            assert_eq!(message, CardValidationError::InvalidDefaultCount.message());
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_unchanged(&store);

    let drone_scope_task = entity(27);
    let drone_scope_drone = entity(28);
    let mismatched_drone = store.emit_card(
        &CardAuthorScope::Drone {
            task_id: drone_scope_task.clone(),
            drone_id: drone_scope_drone.clone(),
        },
        &note_authoring("Drone", "body"),
        ids(29, 30),
        1_000,
    );
    match mismatched_drone {
        Err(StoreError::InvalidInput(message)) => {
            assert_eq!(message, CardValidationError::InvalidDroneScope.message());
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_unchanged(&store);

    let too_long_body = "a".repeat(65_537);
    let oversized = store.emit_card(
        &CardAuthorScope::Host,
        &note_authoring("Oversized", &too_long_body),
        ids(31, 32),
        1_000,
    );
    match oversized {
        Err(StoreError::InvalidInput(message)) => {
            assert_eq!(message, CardValidationError::BodyTooLong.message());
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_unchanged(&store);

    let next = store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Next", "hello"),
            ids(40, 41),
            6_000,
        )
        .expect("next valid card");
    assert_eq!(next.committed_events[0].seq, 2);
    store.close_clean().expect("close clean");
}

#[test]
fn read_methods_validate_inputs_refuse_closed_and_map_corrupt_rows() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let error = store.card_by_id("").expect_err("empty card id");
    assert!(matches!(error, StoreError::InvalidInput(_)));
    let valid_id = entity(1);
    for (card_id, revision_id) in [("", valid_id.as_str()), (valid_id.as_str(), ""), ("", "")] {
        let error = store
            .card_revision(card_id, revision_id)
            .expect_err("empty revision input");
        assert!(matches!(error, StoreError::InvalidInput(_)));
    }

    let card_ids = ids(90, 91);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Corrupt target", "hello"),
            card_ids.clone(),
            2_000,
        )
        .expect("emit card");
    store.close_clean().expect("close clean");

    let error = store
        .card_by_id(&card_ids.card_id)
        .expect_err("closed card read refused");
    assert!(matches!(error, StoreError::Closed));
    let error = store
        .card_revision(&card_ids.card_id, &card_ids.revision_id)
        .expect_err("closed revision read refused");
    assert!(matches!(error, StoreError::Closed));
    let error = store.snapshot().expect_err("closed snapshot refused");
    assert!(matches!(error, StoreError::Closed));
    let error = store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Closed", "hello"),
            ids(92, 93),
            3_000,
        )
        .expect_err("closed emit refused");
    assert!(matches!(error, StoreError::Closed));

    let admin = Connection::open(&db).expect("admin connection");
    admin
        .execute_batch("PRAGMA ignore_check_constraints = ON;")
        .expect("ignore checks");

    admin
        .execute(
            "UPDATE cards SET actions_json = '{' WHERE id = ?1",
            params![card_ids.card_id],
        )
        .expect("corrupt actions json");
    let reopened = Store::open(&db).expect("reopen corrupt actions");
    assert!(matches!(
        reopened.card_by_id(&card_ids.card_id),
        Err(StoreError::Corrupt)
    ));
    assert!(matches!(reopened.snapshot(), Err(StoreError::Corrupt)));
    reopened.close_clean().expect("close clean");

    admin
        .execute(
            "UPDATE cards SET actions_json = '[]', author = 'robot' WHERE id = ?1",
            params![card_ids.card_id],
        )
        .expect("corrupt author");
    let reopened = Store::open(&db).expect("reopen corrupt author");
    assert!(matches!(
        reopened.card_by_id(&card_ids.card_id),
        Err(StoreError::Corrupt)
    ));
    reopened.close_clean().expect("close clean");

    admin
        .execute(
            "UPDATE cards SET author = 'host', status = 'paused' WHERE id = ?1",
            params![card_ids.card_id],
        )
        .expect("corrupt status");
    let reopened = Store::open(&db).expect("reopen corrupt status");
    assert!(matches!(
        reopened.card_by_id(&card_ids.card_id),
        Err(StoreError::Corrupt)
    ));
    reopened.close_clean().expect("close clean");

    admin
        .execute(
            "UPDATE cards SET status = 'open' WHERE id = ?1",
            params![card_ids.card_id],
        )
        .expect("restore status");
    admin
        .execute_batch("DROP TRIGGER card_revisions_no_update;")
        .expect("drop immutability trigger for corruption simulation");
    admin
        .execute(
            "UPDATE card_revisions SET sha256 = 'short' WHERE revision_id = ?1",
            params![card_ids.revision_id],
        )
        .expect("corrupt revision sha");
    drop(admin);
    let reopened = Store::open(&db).expect("reopen corrupt revision");
    assert_eq!(
        reopened
            .card_by_id(&card_ids.card_id)
            .expect("card still readable"),
        Some(StoredCard {
            id: card_ids.card_id.clone(),
            project_id: None,
            task_id: None,
            drone_id: None,
            session_id: None,
            author: CardAuthor::Host,
            title: "Corrupt target".to_string(),
            status: CardStatus::Open,
            current_revision_id: card_ids.revision_id.clone(),
            actions: Vec::new(),
            evidence: None,
            read_at_ms: None,
            answered_at_ms: None,
            withdrawn_at_ms: None,
            created_at_ms: 2_000,
            updated_at_ms: 2_000,
        })
    );
    assert!(matches!(
        reopened.card_revision(&card_ids.card_id, &card_ids.revision_id),
        Err(StoreError::Corrupt)
    ));
    reopened.close_clean().expect("close clean");
}

#[test]
fn card_reads_map_corrupt_evidence_json_to_corrupt_error() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let card_ids = ids(95, 96);
    store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Evidence corruption target", "hello"),
            card_ids.clone(),
            2_000,
        )
        .expect("emit card");
    store.close_clean().expect("close clean");

    let admin = Connection::open(&db).expect("admin connection");
    admin
        .execute_batch("PRAGMA ignore_check_constraints = ON;")
        .expect("ignore checks");

    admin
        .execute(
            "UPDATE cards SET evidence_json = '{' WHERE id = ?1",
            params![card_ids.card_id],
        )
        .expect("corrupt evidence json");
    let reopened = Store::open(&db).expect("reopen corrupt evidence json");
    assert!(matches!(
        reopened.card_by_id(&card_ids.card_id),
        Err(StoreError::Corrupt)
    ));
    assert!(matches!(reopened.snapshot(), Err(StoreError::Corrupt)));
    reopened.close_clean().expect("close clean");

    admin
        .execute(
            "UPDATE cards SET evidence_json = '{\"whatChanged\":\"missing required fields\"}' \
             WHERE id = ?1",
            params![card_ids.card_id],
        )
        .expect("malformed evidence shape");
    let reopened = Store::open(&db).expect("reopen malformed evidence shape");
    assert!(matches!(
        reopened.card_by_id(&card_ids.card_id),
        Err(StoreError::Corrupt)
    ));
    assert!(matches!(reopened.snapshot(), Err(StoreError::Corrupt)));
    reopened.close_clean().expect("close clean");

    admin
        .execute(
            "UPDATE cards SET evidence_json = NULL WHERE id = ?1",
            params![card_ids.card_id],
        )
        .expect("restore null evidence");
    drop(admin);
    let reopened = Store::open(&db).expect("reopen restored evidence");
    assert!(
        reopened
            .card_by_id(&card_ids.card_id)
            .expect("card readable")
            .is_some()
    );
    reopened.close_clean().expect("close clean");
}

#[test]
fn snapshot_orders_cards_and_carries_all_states_without_bodies() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let card_c_ids = ids(60, 61);
    let card_b_ids = ids(40, 41);
    let card_a_ids = ids(50, 51);
    let card_d_ids = ids(70, 71);

    let card_c = store
        .emit_card(
            &CardAuthorScope::Host,
            &note_authoring("Card C", "unique-body-c"),
            card_c_ids.clone(),
            500,
        )
        .expect("card c");
    let card_b = store
        .emit_card(
            &CardAuthorScope::Mind,
            &note_authoring("Card B", "unique-body-b"),
            card_b_ids.clone(),
            1_000,
        )
        .expect("card b");
    let card_a = store
        .emit_card(
            &CardAuthorScope::Host,
            &host_decision_authoring("Card A", "unique-body-a"),
            card_a_ids.clone(),
            1_000,
        )
        .expect("card a");
    let card_d = store
        .emit_card(
            &CardAuthorScope::Host,
            &host_decision_authoring("Card D", "unique-body-d"),
            card_d_ids.clone(),
            2_000,
        )
        .expect("card d");
    store.close_clean().expect("close before state update");

    let admin = Connection::open(&db).expect("admin connection");
    admin
        .execute(
            "UPDATE cards SET status = 'withdrawn', withdrawn_at = 600, updated_at = 600 \
             WHERE id = ?1",
            params![card_c_ids.card_id],
        )
        .expect("withdraw card c");
    admin
        .execute(
            "UPDATE cards SET read_at = 1050, updated_at = 1050 WHERE id = ?1",
            params![card_b_ids.card_id],
        )
        .expect("read card b");
    admin
        .execute(
            "UPDATE cards SET status = 'answered', read_at = 1100, answered_at = 1200, \
             updated_at = 1200 WHERE id = ?1",
            params![card_a_ids.card_id],
        )
        .expect("answer card a");
    drop(admin);

    let reopened = Store::open(&db).expect("reopen store");
    let snapshot = reopened.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 4);

    let mut expected_c = card_c.card;
    expected_c.status = CardStatus::Withdrawn;
    expected_c.withdrawn_at_ms = Some(600);
    expected_c.updated_at_ms = 600;

    let mut expected_b = card_b.card;
    expected_b.read_at_ms = Some(1050);
    expected_b.updated_at_ms = 1050;

    let mut expected_a = card_a.card;
    expected_a.status = CardStatus::Answered;
    expected_a.read_at_ms = Some(1100);
    expected_a.answered_at_ms = Some(1200);
    expected_a.updated_at_ms = 1200;

    let expected_d = card_d.card;

    assert_eq!(
        snapshot.cards,
        vec![expected_c, expected_b, expected_a, expected_d]
    );
    let debug = format!("{:?}", snapshot.cards);
    assert!(!debug.contains("unique-body"));
    reopened.close_clean().expect("close clean");

    let reopened_again = Store::open(&db).expect("reopen again");
    let snapshot_again = reopened_again.snapshot().expect("snapshot again");
    assert_eq!(snapshot_again.cards, snapshot.cards);
    assert_eq!(snapshot_again.seq, snapshot.seq);
    reopened_again.close_clean().expect("close clean");
}
