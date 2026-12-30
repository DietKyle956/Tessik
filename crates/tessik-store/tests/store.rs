use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Barrier};
use std::thread;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use tempfile::tempdir;
use tessik_contract::{
    ActorKind, CommandResult, EVENT_HUB_NAME_SET, EVENT_MODEL_ROLE_CHANGED, EventActor,
    EventPayload, EventRefs, HubNameSet, ModelRole, Provider, RoleAssignment, RoleOverrideCleared,
    RoleOverrideSet, ThinkingLevel,
};
use tessik_store::{
    ClearRoleOverrideInput, EventsQuery, META_CLEAN_SHUTDOWN, NewEvent, SUPPORTED_SCHEMA_VERSION,
    SetRoleOverrideInput, Store, StoreError, StoredEvent,
};

fn event(event_type: &str, created_at_ms: i64, refs: EventRefs, payload: EventPayload) -> NewEvent {
    NewEvent {
        event_type: event_type.to_string(),
        actor: EventActor {
            kind: ActorKind::Host,
        },
        created_at_ms,
        refs,
        payload,
    }
}

fn query() -> EventsQuery {
    EventsQuery {
        limit: 100,
        ..EventsQuery::default()
    }
}

fn seqs(store: &Store, query: &EventsQuery) -> Vec<u64> {
    store
        .events(query)
        .expect("events query")
        .into_iter()
        .map(|event| event.seq)
        .collect()
}

fn directory_entries(path: &Path) -> Vec<String> {
    let mut entries: Vec<String> = std::fs::read_dir(path)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    entries.sort();
    entries
}

fn corrupt_events_root_page(path: &Path) {
    let root_page: u32 = {
        let conn = Connection::open(path).expect("direct open");
        conn.query_row(
            "SELECT rootpage FROM sqlite_master WHERE type = 'table' AND name = 'events'",
            [],
            |row| row.get(0),
        )
        .expect("events root page")
    };
    assert!(
        root_page > 1,
        "events root page must not be the database header page"
    );
    let mut bytes = std::fs::read(path).expect("read database bytes");
    let page_size_word = u16::from_be_bytes([bytes[16], bytes[17]]);
    let page_size = if page_size_word == 1 {
        65_536usize
    } else {
        usize::from(page_size_word)
    };
    let start = (root_page as usize - 1) * page_size;
    assert!(
        start + page_size <= bytes.len(),
        "events root page must lie inside the database file"
    );
    // Damage the whole events root page while leaving the SQLite header
    // (page 1) and PRAGMA user_version readable.
    bytes[start..start + page_size].fill(0xFF);
    std::fs::write(path, bytes).expect("write corrupted database");
}

#[test]
fn opens_with_required_schema_indexes_and_pragmas() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));
    let journal_mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal mode");
    assert_eq!(journal_mode, "wal");

    for table in [
        "meta",
        "events",
        "command_receipts",
        "settings",
        "artifacts",
        "artifact_links",
        "cards",
        "card_revisions",
        "card_resolutions",
        "card_messages",
        "wakes",
        "sessions",
        "turn_cutoffs",
        "usage_events",
        "projects",
        "repositories",
        "repository_checks",
        "repository_required_checks",
        "repository_risky_paths",
    ] {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table],
                |row| row.get(0),
            )
            .expect("table lookup");
        assert_eq!(count, 1, "missing table {table}");
    }

    let event_foreign_keys: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_foreign_key_list('events')",
            [],
            |row| row.get(0),
        )
        .expect("events foreign keys");
    assert_eq!(event_foreign_keys, 0);

    let fk: (String, String, String, String, String) = conn
        .query_row(
            "SELECT \"table\", \"from\", \"to\", on_delete, on_update \
             FROM pragma_foreign_key_list('artifact_links')",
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
        .expect("artifact_links foreign key");
    assert_eq!(fk.0, "artifacts");
    assert_eq!(fk.1, "artifact_id");
    assert_eq!(fk.2, "id");
    assert_eq!(fk.3, "RESTRICT");
    assert_eq!(fk.4, "RESTRICT");

    let expected_indexes: [(&str, &str, &[&str]); 19] = [
        ("idx_events_project_seq", "events", &["project_id", "seq"]),
        ("idx_events_task_seq", "events", &["task_id", "seq"]),
        ("idx_events_drone_seq", "events", &["drone_id", "seq"]),
        ("idx_events_card_seq", "events", &["card_id", "seq"]),
        ("idx_events_session_seq", "events", &["session_id", "seq"]),
        ("idx_events_repo_seq", "events", &["repo_id", "seq"]),
        (
            "idx_artifact_links_owner",
            "artifact_links",
            &["owner_type", "owner_id"],
        ),
        ("idx_card_revisions_card", "card_revisions", &["card_id"]),
        (
            "idx_card_resolutions_revision",
            "card_resolutions",
            &["revision_id"],
        ),
        (
            "idx_wakes_pending",
            "wakes",
            &["status", "created_at", "id"],
        ),
        ("idx_wakes_card", "wakes", &["card_id"]),
        (
            "idx_card_messages_thread",
            "card_messages",
            &["card_id", "created_at", "id"],
        ),
        ("idx_sessions_status", "sessions", &["status"]),
        ("idx_sessions_drone", "sessions", &["drone_id"]),
        (
            "idx_sessions_one_open_per_dir",
            "sessions",
            &["session_dir"],
        ),
        (
            "idx_turn_cutoffs_session_created",
            "turn_cutoffs",
            &["session_id", "created_at"],
        ),
        (
            "idx_turn_cutoffs_one_open_per_session",
            "turn_cutoffs",
            &["session_id"],
        ),
        ("idx_projects_one_personal", "projects", &["kind"]),
        (
            "idx_repositories_project_created",
            "repositories",
            &["project_id", "created_at", "id"],
        ),
    ];
    for (index_name, table_name, expected_columns) in expected_indexes {
        let owner_table: Option<String> = conn
            .query_row(
                "SELECT tbl_name FROM sqlite_master WHERE type = 'index' AND name = ?1",
                params![index_name],
                |row| row.get(0),
            )
            .optional()
            .expect("index lookup");
        assert_eq!(owner_table.as_deref(), Some(table_name));
        let mut stmt = conn
            .prepare(&format!("PRAGMA index_info({index_name})"))
            .expect("index info");
        let columns: Vec<String> = stmt
            .query_map([], |row| row.get(2))
            .expect("index rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("index column names");
        let expected: Vec<String> = expected_columns
            .iter()
            .map(|column| (*column).to_string())
            .collect();
        assert_eq!(columns, expected);
    }
}

#[test]
fn schema_enforces_constraints_and_foreign_keys() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable foreign keys");

    assert!(
        conn.execute("INSERT INTO meta (key, value) VALUES ('', 'v')", [])
            .is_err()
    );
    assert!(
        conn.execute("INSERT INTO meta (key, value) VALUES ('k', NULL)", [])
            .is_err()
    );

    let event_sql = "INSERT INTO events (type, actor, project_id, payload_json, created_at) \
         VALUES (?1, ?2, NULL, ?3, ?4)";
    assert!(
        conn.execute(event_sql, params!["ok", "{\"kind\":\"host\"}", "{}", 0i64])
            .is_ok()
    );
    assert!(
        conn.execute(event_sql, params!["", "{}", "{}", 0i64])
            .is_err()
    );
    assert!(
        conn.execute(event_sql, params!["ok", "not-json", "{}", 0i64])
            .is_err()
    );
    assert!(
        conn.execute(event_sql, params!["ok", "{}", "not-json", 0i64])
            .is_err()
    );
    assert!(
        conn.execute(event_sql, params!["ok", "{}", "{}", -1i64])
            .is_err()
    );

    let receipt_sql = "INSERT INTO command_receipts (command_id, payload_hash, result_json, created_at) \
         VALUES (?1, ?2, ?3, ?4)";
    assert!(
        conn.execute(receipt_sql, params!["c1", "hash", "{}", 0i64])
            .is_ok()
    );
    assert!(
        conn.execute(receipt_sql, params!["", "hash", "{}", 0i64])
            .is_err()
    );
    assert!(
        conn.execute(receipt_sql, params!["c2", "", "{}", 0i64])
            .is_err()
    );
    assert!(
        conn.execute(receipt_sql, params!["c3", "hash", "{", 0i64])
            .is_err()
    );
    assert!(
        conn.execute(receipt_sql, params!["c4", "hash", "{}", -1i64])
            .is_err()
    );

    let setting_sql = "INSERT INTO settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)";
    assert!(conn.execute(setting_sql, params!["s1", "{}", 0i64]).is_ok());
    assert!(conn.execute(setting_sql, params!["", "{}", 0i64]).is_err());
    assert!(conn.execute(setting_sql, params!["s2", "{", 0i64]).is_err());
    assert!(
        conn.execute(setting_sql, params!["s3", "{}", -1i64])
            .is_err()
    );

    let artifact_sql = "INSERT INTO artifacts (id, sha256, byte_size, media_type, original_filename, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
    let sha_a = "a".repeat(64);
    assert!(
        conn.execute(
            artifact_sql,
            params!["art-1", sha_a, 5i64, "text/plain", "a.txt", 0i64]
        )
        .is_ok()
    );
    let sha_duplicate = "a".repeat(64);
    assert!(
        conn.execute(
            artifact_sql,
            params!["art-2", sha_duplicate, 5i64, "text/plain", "b.txt", 0i64]
        )
        .is_err()
    );
    let sha_short = "b".repeat(63);
    assert!(
        conn.execute(
            artifact_sql,
            params!["art-3", sha_short, 5i64, "text/plain", "c.txt", 0i64]
        )
        .is_err()
    );
    let sha_negative = "c".repeat(64);
    assert!(
        conn.execute(
            artifact_sql,
            params!["art-4", sha_negative, -1i64, "text/plain", "d.txt", 0i64]
        )
        .is_err()
    );
    let sha_media = "d".repeat(64);
    assert!(
        conn.execute(
            artifact_sql,
            params!["art-5", sha_media, 5i64, "", "e.txt", 0i64]
        )
        .is_err()
    );
    let sha_id = "e".repeat(64);
    assert!(
        conn.execute(
            artifact_sql,
            params!["", sha_id, 5i64, "text/plain", "f.txt", 0i64]
        )
        .is_err()
    );

    let link_sql = "INSERT INTO artifact_links (artifact_id, owner_type, owner_id, role) \
                    VALUES (?1, ?2, ?3, ?4)";
    assert!(
        conn.execute(link_sql, params!["art-1", "card", "card-1", "attachment"])
            .is_ok()
    );
    assert!(
        conn.execute(link_sql, params!["art-1", "card", "card-1", "attachment"])
            .is_err()
    );
    assert!(
        conn.execute(link_sql, params!["missing", "card", "card-2", "attachment"])
            .is_err()
    );
    assert!(
        conn.execute(link_sql, params!["art-1", "", "card-1", "attachment"])
            .is_err()
    );
    assert!(
        conn.execute(link_sql, params!["art-1", "card", "", "attachment"])
            .is_err()
    );
    assert!(
        conn.execute(link_sql, params!["art-1", "card", "card-1", ""])
            .is_err()
    );
    assert!(
        conn.execute("DELETE FROM artifacts WHERE id = 'art-1'", [])
            .is_err()
    );
    assert!(
        conn.execute(
            "UPDATE artifacts SET id = 'art-moved' WHERE id = 'art-1'",
            []
        )
        .is_err()
    );
}

#[test]
fn newer_schema_is_refused_without_mutation() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let newer = SUPPORTED_SCHEMA_VERSION + 1;
    {
        let conn = Connection::open(&db).expect("direct open");
        conn.execute_batch(&format!(
            "CREATE TABLE marker (id INTEGER PRIMARY KEY); PRAGMA user_version = {newer};"
        ))
        .expect("seed newer schema");
    }
    let before_bytes = std::fs::read(&db).expect("read before");
    let before_entries = directory_entries(dir.path());

    let error = Store::open(&db).err().expect("newer schema must fail");
    match error {
        StoreError::NewerSchema { found, supported } => {
            assert_eq!(found, newer);
            assert_eq!(supported, SUPPORTED_SCHEMA_VERSION);
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let after_bytes = std::fs::read(&db).expect("read after");
    assert_eq!(before_bytes, after_bytes);
    assert_eq!(before_entries, directory_entries(dir.path()));
}

#[test]
fn record_id_is_valid_random_and_stable_across_clean_reopen() {
    let dir = tempdir().expect("tempdir");
    let first_db = dir.path().join("first.db");
    let second_db = dir.path().join("second.db");

    let store = Store::open(&first_db).expect("open first");
    let first_id = store.snapshot().expect("snapshot").record_id;
    let parsed = uuid::Uuid::parse_str(&first_id).expect("record id is a UUID");
    assert_eq!(parsed.get_version_num(), 4);
    store.close_clean().expect("close clean");

    let reopened = Store::open(&first_db).expect("reopen first");
    let second_id = reopened.snapshot().expect("snapshot").record_id;
    assert_eq!(first_id, second_id);
    reopened.close_clean().expect("close clean");

    let other_store = Store::open(&second_db).expect("open second");
    let other_id = other_store.snapshot().expect("snapshot").record_id;
    assert_ne!(first_id, other_id);
    assert!(uuid::Uuid::parse_str(&other_id).is_ok());
    other_store.close_clean().expect("close clean");
}

#[test]
fn clean_shutdown_marker_is_cleared_on_open_and_set_on_clean_close() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");

    let fresh = Store::open(&db).expect("open fresh");
    assert!(!fresh.prior_clean_shutdown());
    drop(fresh);

    let after_unclean = Store::open(&db).expect("open after unclean");
    assert!(!after_unclean.prior_clean_shutdown());
    after_unclean.close_clean().expect("close clean");

    {
        let conn = Connection::open(&db).expect("direct open");
        let marker: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![META_CLEAN_SHUTDOWN],
                |row| row.get(0),
            )
            .optional()
            .expect("marker read");
        assert_eq!(marker.as_deref(), Some("1"));
    }

    let after_clean = Store::open(&db).expect("open after clean");
    assert!(after_clean.prior_clean_shutdown());
    assert_eq!(
        after_clean
            .snapshot()
            .expect("snapshot after clean reopen")
            .seq,
        0
    );
    {
        let conn = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("read only open");
        let marker: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![META_CLEAN_SHUTDOWN],
                |row| row.get(0),
            )
            .optional()
            .expect("marker read");
        assert_eq!(marker, None);
    }
    drop(after_clean);

    let after_unclean_again = Store::open(&db).expect("open after unclean again");
    assert!(!after_unclean_again.prior_clean_shutdown());
    after_unclean_again.close_clean().expect("close clean");
    after_unclean_again
        .close_clean()
        .expect("second close is idempotent");

    let after_clean_again = Store::open(&db).expect("open after clean again");
    assert!(after_clean_again.prior_clean_shutdown());
    after_clean_again.close_clean().expect("close clean");
}

#[test]
fn append_event_and_query_events_with_ordering_and_filters() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let first_refs = EventRefs {
        project_id: Some("p1".to_string()),
        task_id: Some("t1".to_string()),
        drone_id: Some("d1".to_string()),
        card_id: Some("c1".to_string()),
        session_id: Some("s1".to_string()),
        repo_id: None,
    };
    let first_payload = EventPayload::from_fields(BTreeMap::from([(
        "title".to_string(),
        serde_json::json!("first"),
    )]));

    let seq1 = store
        .append_event(event(
            "first_event",
            1_000,
            first_refs.clone(),
            first_payload.clone(),
        ))
        .expect("append first");
    let mut second = event(
        "second_event",
        2_000,
        EventRefs {
            project_id: Some("p1".to_string()),
            task_id: Some("t2".to_string()),
            ..EventRefs::default()
        },
        EventPayload::default(),
    );
    second.actor = EventActor {
        kind: ActorKind::Mind,
    };
    let seq2 = store.append_event(second).expect("append second");
    let mut third = event(
        "third_event",
        3_000,
        EventRefs {
            project_id: Some("p2".to_string()),
            drone_id: Some("d2".to_string()),
            ..EventRefs::default()
        },
        EventPayload::default(),
    );
    third.actor = EventActor {
        kind: ActorKind::Drone,
    };
    let seq3 = store.append_event(third).expect("append third");
    let seq4 = store
        .append_event(event(
            "bare",
            4_000,
            EventRefs::default(),
            EventPayload::default(),
        ))
        .expect("append fourth");

    assert_eq!((seq1, seq2, seq3, seq4), (1, 2, 3, 4));

    let all = store.events(&query()).expect("all events");
    assert_eq!(
        all.iter().map(|event| event.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    assert_eq!(
        all[0],
        StoredEvent {
            seq: 1,
            event_type: "first_event".to_string(),
            actor: EventActor {
                kind: ActorKind::Host
            },
            created_at_ms: 1_000,
            refs: first_refs,
            payload: first_payload,
        }
    );
    assert_eq!(all[1].actor.kind, ActorKind::Mind);
    assert_eq!(all[2].actor.kind, ActorKind::Drone);
    assert_eq!(all[3].refs, EventRefs::default());

    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                after_seq: Some(2),
                ..query()
            }
        ),
        vec![3, 4]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                before_seq: Some(3),
                ..query()
            }
        ),
        vec![1, 2]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                after_seq: Some(1),
                before_seq: Some(4),
                ..query()
            }
        ),
        vec![2, 3]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                limit: 2,
                ..EventsQuery::default()
            }
        ),
        vec![1, 2]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                limit: 0,
                ..EventsQuery::default()
            }
        ),
        Vec::<u64>::new()
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                project_id: Some("p1".to_string()),
                ..query()
            }
        ),
        vec![1, 2]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                task_id: Some("t2".to_string()),
                ..query()
            }
        ),
        vec![2]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                drone_id: Some("d1".to_string()),
                ..query()
            }
        ),
        vec![1]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                drone_id: Some("d2".to_string()),
                ..query()
            }
        ),
        vec![3]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                card_id: Some("c1".to_string()),
                ..query()
            }
        ),
        vec![1]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                session_id: Some("s1".to_string()),
                ..query()
            }
        ),
        vec![1]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                project_id: Some("p1".to_string()),
                task_id: Some("t1".to_string()),
                ..query()
            }
        ),
        vec![1]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                task_id: Some("t1".to_string()),
                drone_id: Some("d2".to_string()),
                ..query()
            }
        ),
        Vec::<u64>::new()
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                after_seq: Some(i64::MAX as u64 + 1),
                project_id: Some("p1".to_string()),
                ..query()
            }
        ),
        Vec::<u64>::new()
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                before_seq: Some(u64::MAX),
                task_id: Some("t2".to_string()),
                ..query()
            }
        ),
        vec![2]
    );

    store.close_clean().expect("close clean");
    let reopened = Store::open(&db).expect("reopen store");
    let seq5 = reopened
        .append_event(event(
            "after_reopen",
            5_000,
            EventRefs::default(),
            EventPayload::default(),
        ))
        .expect("append fifth");
    assert_eq!(seq5, 5);
    assert_eq!(reopened.snapshot().expect("snapshot").seq, 5);
    assert_eq!(seqs(&reopened, &query()), vec![1, 2, 3, 4, 5]);
    reopened.close_clean().expect("close clean");
}

#[test]
fn settings_are_typed_upserted_and_in_snapshot() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let initial = store.snapshot().expect("snapshot");
    assert_eq!(initial.seq, 0);
    assert!(initial.settings.is_empty());
    let record_id = initial.record_id.clone();

    store
        .set_setting("hub_name", "\"Tessik\"", 100)
        .expect("set hub_name");
    store.set_setting("flag", "true", 101).expect("set flag");
    store
        .set_setting("config", "{\"a\":1}", 102)
        .expect("set config");

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 0);
    assert_eq!(snapshot.record_id, record_id);
    assert_eq!(
        snapshot.settings.get("hub_name"),
        Some(&serde_json::json!("Tessik"))
    );
    assert_eq!(
        snapshot.settings.get("flag"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        snapshot.settings.get("config"),
        Some(&serde_json::json!({"a": 1}))
    );
    let keys: Vec<&str> = snapshot.settings.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["config", "flag", "hub_name"]);

    store
        .set_setting("flag", "false", 200)
        .expect("update flag");
    store
        .append_event(event(
            "after_settings",
            500,
            EventRefs::default(),
            EventPayload::default(),
        ))
        .expect("append event");
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 1);
    assert_eq!(
        snapshot.settings.get("flag"),
        Some(&serde_json::json!(false))
    );
    store.close_clean().expect("close clean");

    {
        let conn = Connection::open(&db).expect("direct open");
        let updated_at: i64 = conn
            .query_row(
                "SELECT updated_at FROM settings WHERE key = 'flag'",
                [],
                |row| row.get(0),
            )
            .expect("updated_at");
        assert_eq!(updated_at, 200);
    }

    let reopened = Store::open(&db).expect("reopen store");
    let snapshot = reopened.snapshot().expect("snapshot");
    assert_eq!(snapshot.record_id, record_id);
    assert_eq!(snapshot.seq, 1);
    assert_eq!(
        snapshot.settings.get("flag"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        snapshot.settings.get("config"),
        Some(&serde_json::json!({"a": 1}))
    );
    reopened.close_clean().expect("close clean");
}

#[test]
fn invalid_inputs_are_rejected_without_writes_and_closed_store_refuses() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    assert!(matches!(
        store
            .append_event(event("", 0, EventRefs::default(), EventPayload::default()))
            .err(),
        Some(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store
            .append_event(event(
                "valid_type",
                -1,
                EventRefs::default(),
                EventPayload::default()
            ))
            .err(),
        Some(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.set_setting("", "1", 0).err(),
        Some(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.set_setting("key", "{", 0).err(),
        Some(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.set_setting("key", "1", -1).err(),
        Some(StoreError::InvalidInput(_))
    ));

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 0);
    assert!(snapshot.settings.is_empty());
    assert!(store.events(&query()).expect("events").is_empty());

    store.close_clean().expect("close clean");
    store.close_clean().expect("second close is idempotent");
    assert!(matches!(store.snapshot().err(), Some(StoreError::Closed)));
    assert!(matches!(
        store.events(&query()).err(),
        Some(StoreError::Closed)
    ));
    assert!(matches!(
        store
            .events(&EventsQuery {
                after_seq: Some(u64::MAX),
                ..query()
            })
            .err(),
        Some(StoreError::Closed)
    ));
    assert!(matches!(
        store.set_setting("key", "1", 0).err(),
        Some(StoreError::Closed)
    ));
    assert!(matches!(
        store
            .append_event(event(
                "valid_type",
                0,
                EventRefs::default(),
                EventPayload::default()
            ))
            .err(),
        Some(StoreError::Closed)
    ));
}

#[test]
fn set_hub_name_commits_setting_event_and_receipt() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let outcome = store
        .set_hub_name("cmd-1", "hash-1", "Tessik Hub", 1_000)
        .expect("set hub name");

    let expected_result = CommandResult::HubNameSet(HubNameSet {
        hub_name: "Tessik Hub".to_string(),
    });
    assert_eq!(outcome.result, expected_result);
    let mut expected_payload = BTreeMap::new();
    expected_payload.insert(
        "hubName".to_string(),
        serde_json::Value::String("Tessik Hub".to_string()),
    );
    let expected_event = StoredEvent {
        seq: 1,
        event_type: EVENT_HUB_NAME_SET.to_string(),
        actor: EventActor {
            kind: ActorKind::Host,
        },
        created_at_ms: 1_000,
        refs: EventRefs::default(),
        payload: EventPayload::from_fields(expected_payload),
    };
    assert_eq!(outcome.committed_events, vec![expected_event.clone()]);

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 1);
    assert_eq!(
        snapshot.settings.get("hub_name"),
        Some(&serde_json::json!("Tessik Hub"))
    );
    let events = store.events(&query()).expect("events");
    assert_eq!(events, vec![expected_event]);

    store.close_clean().expect("close clean");
    {
        let conn = Connection::open(&db).expect("direct open");
        let (value_json, updated_at): (String, i64) = conn
            .query_row(
                "SELECT value_json, updated_at FROM settings WHERE key = 'hub_name'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("settings row");
        assert_eq!(value_json, "\"Tessik Hub\"");
        assert_eq!(updated_at, 1_000);
        let (payload_hash, result_json): (String, String) = conn
            .query_row(
                "SELECT payload_hash, result_json FROM command_receipts WHERE command_id = 'cmd-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("receipt row");
        assert_eq!(payload_hash, "hash-1");
        assert_eq!(
            serde_json::from_str::<CommandResult>(&result_json).expect("stored result"),
            expected_result
        );
    }
}

#[test]
fn set_hub_name_replay_returns_stored_result_without_writes() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let first = store
        .set_hub_name("cmd-replay", "hash-a", "First", 100)
        .expect("first command");
    assert_eq!(first.committed_events.len(), 1);

    let replay = store
        .set_hub_name("cmd-replay", "hash-a", "Different Payload", 999)
        .expect("replay command");
    assert_eq!(replay.result, first.result);
    assert!(replay.committed_events.is_empty());

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 1);
    assert_eq!(
        snapshot.settings.get("hub_name"),
        Some(&serde_json::json!("First"))
    );
    assert_eq!(
        store.events(&query()).expect("events"),
        first.committed_events
    );
    store.close_clean().expect("close clean");
}

#[test]
fn set_hub_name_conflict_leaves_state_unchanged() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    store
        .set_hub_name("cmd-conflict", "hash-a", "Original", 100)
        .expect("first command");

    let error = store
        .set_hub_name("cmd-conflict", "hash-b", "Changed", 200)
        .expect_err("conflict");
    assert!(matches!(error, StoreError::Conflict));
    assert_eq!(error.to_string(), "command id conflict");
    assert!(!error.to_string().contains('/'));
    assert!(std::error::Error::source(&error).is_none());

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 1);
    assert_eq!(
        snapshot.settings.get("hub_name"),
        Some(&serde_json::json!("Original"))
    );
    let events = store.events(&query()).expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].seq, 1);

    store.close_clean().expect("close clean");
    {
        let conn = Connection::open(&db).expect("direct open");
        let (value_json, updated_at): (String, i64) = conn
            .query_row(
                "SELECT value_json, updated_at FROM settings WHERE key = 'hub_name'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("settings row");
        assert_eq!(value_json, "\"Original\"");
        assert_eq!(updated_at, 100);
        let receipt_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM command_receipts", [], |row| {
                row.get(0)
            })
            .expect("receipt count");
        assert_eq!(receipt_count, 1);
    }
}

#[test]
fn set_hub_name_second_command_increments_seq() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let first = store
        .set_hub_name("cmd-1", "hash-1", "One", 100)
        .expect("first command");
    let second = store
        .set_hub_name("cmd-2", "hash-2", "Two", 200)
        .expect("second command");

    assert_eq!(first.committed_events[0].seq, 1);
    assert_eq!(second.committed_events[0].seq, 2);
    assert_eq!(
        second.result,
        CommandResult::HubNameSet(HubNameSet {
            hub_name: "Two".to_string(),
        })
    );
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 2);
    assert_eq!(
        snapshot.settings.get("hub_name"),
        Some(&serde_json::json!("Two"))
    );
    assert_eq!(seqs(&store, &query()), vec![1, 2]);
    store.close_clean().expect("close clean");
}

#[test]
fn set_hub_name_receipts_and_sequence_survive_reopen() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let first = store
        .set_hub_name("cmd-1", "hash-1", "Persisted", 100)
        .expect("first command");
    store.close_clean().expect("close clean");

    let reopened = Store::open(&db).expect("reopen store");
    let snapshot = reopened.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 1);
    assert_eq!(
        snapshot.settings.get("hub_name"),
        Some(&serde_json::json!("Persisted"))
    );

    let replay = reopened
        .set_hub_name("cmd-1", "hash-1", "Persisted", 100)
        .expect("replay after reopen");
    assert_eq!(replay.result, first.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(seqs(&reopened, &query()), vec![1]);

    let next = reopened
        .set_hub_name("cmd-2", "hash-2", "Continued", 200)
        .expect("next command");
    assert_eq!(next.committed_events.len(), 1);
    assert_eq!(next.committed_events[0].seq, 2);
    assert_eq!(
        reopened
            .snapshot()
            .expect("snapshot")
            .settings
            .get("hub_name"),
        Some(&serde_json::json!("Continued"))
    );
    assert_eq!(seqs(&reopened, &query()), vec![1, 2]);
    reopened.close_clean().expect("close clean");
}

#[test]
fn set_hub_name_invalid_inputs_are_rejected_without_writes() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    assert!(matches!(
        store.set_hub_name("", "hash", "Hub", 100).err(),
        Some(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.set_hub_name("cmd", "", "Hub", 100).err(),
        Some(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store
            .set_hub_name("cmd-reuse", "hash-reuse", "Hub", -1)
            .err(),
        Some(StoreError::InvalidInput(_))
    ));

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 0);
    assert!(snapshot.settings.is_empty());
    assert!(store.events(&query()).expect("events").is_empty());

    let outcome = store
        .set_hub_name("cmd-reuse", "hash-reuse", "Hub", 100)
        .expect("id reused after rejected attempt");
    assert_eq!(outcome.committed_events.len(), 1);
    assert_eq!(outcome.committed_events[0].seq, 1);
    assert_eq!(store.snapshot().expect("snapshot").seq, 1);
    store.close_clean().expect("close clean");
}

#[test]
fn concurrent_readers_see_monotonic_snapshots_while_writer_appends() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Arc::new(Store::open(&db).expect("open store"));

    let reader_count = 4;
    let barrier = Arc::new(Barrier::new(reader_count + 1));
    let mut readers = Vec::new();
    for _ in 0..reader_count {
        let store = Arc::clone(&store);
        let barrier = Arc::clone(&barrier);
        readers.push(thread::spawn(move || {
            barrier.wait();
            let mut last_seq = 0u64;
            for _ in 0..100 {
                let snapshot = store.snapshot().expect("snapshot");
                assert!(snapshot.seq >= last_seq);
                last_seq = snapshot.seq;
                let events = store.events(&query()).expect("events");
                for pair in events.windows(2) {
                    assert!(pair[0].seq < pair[1].seq);
                }
            }
            last_seq
        }));
    }

    barrier.wait();
    for expected_seq in 1..=100u64 {
        let assigned = store
            .append_event(event(
                "tick",
                expected_seq as i64,
                EventRefs::default(),
                EventPayload::default(),
            ))
            .expect("append");
        assert_eq!(assigned, expected_seq);
    }

    for handle in readers {
        let last_seq = handle.join().expect("reader thread");
        assert!(last_seq <= 100);
    }

    let snapshot = store.snapshot().expect("final snapshot");
    assert_eq!(snapshot.seq, 100);
    let events = store.events(&query()).expect("final events");
    let actual: Vec<u64> = events.iter().map(|event| event.seq).collect();
    let expected: Vec<u64> = (1u64..=100).collect();
    assert_eq!(actual, expected);
    store.close_clean().expect("close clean");
}

#[test]
fn healthy_database_after_unclean_shutdown_resumes_service() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");

    let store = Store::open(&db).expect("open store");
    let record_id = store.snapshot().expect("snapshot").record_id;
    store
        .set_hub_name("cmd-before-unclean", "hash-1", "Before", 100)
        .expect("commit before unclean shutdown");
    drop(store);

    {
        let conn = Connection::open(&db).expect("direct open");
        let marker: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![META_CLEAN_SHUTDOWN],
                |row| row.get(0),
            )
            .optional()
            .expect("marker read");
        assert_eq!(marker, None, "unclean shutdown must leave no marker");
    }

    let reopened = Store::open(&db).expect("healthy unclean database resumes");
    assert!(!reopened.prior_clean_shutdown());
    let snapshot = reopened.snapshot().expect("snapshot after recovery");
    assert_eq!(snapshot.record_id, record_id);
    assert_eq!(snapshot.seq, 1);
    assert_eq!(
        snapshot.settings.get("hub_name"),
        Some(&serde_json::json!("Before"))
    );
    let next = reopened
        .set_hub_name("cmd-after-unclean", "hash-2", "After", 200)
        .expect("serve commands after recovery");
    assert_eq!(next.committed_events[0].seq, 2);
    assert_eq!(seqs(&reopened, &query()), vec![1, 2]);
    reopened.close_clean().expect("close clean");
}

#[test]
fn corrupt_database_after_unclean_shutdown_is_refused_without_mutation() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store
        .append_event(event(
            "before_corruption",
            1,
            EventRefs::default(),
            EventPayload::default(),
        ))
        .expect("append");
    drop(store);

    {
        let conn = Connection::open(&db).expect("direct open");
        conn.execute_batch("PRAGMA journal_mode = DELETE;")
            .expect("switch to rollback journal");
    }
    corrupt_events_root_page(&db);
    let before_bytes = std::fs::read(&db).expect("read corrupted database");

    let error = Store::open(&db).err().expect("corrupt database must fail");
    assert!(
        matches!(error, StoreError::Corrupt),
        "unexpected error: {error:?}"
    );
    assert_eq!(error.to_string(), "store database is corrupt");
    assert!(std::error::Error::source(&error).is_none());
    assert_eq!(
        before_bytes,
        std::fs::read(&db).expect("read database after refusal")
    );
}

#[test]
fn unopenable_database_is_refused_as_corrupt_without_mutation() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let garbage = b"this is not a sqlite database".to_vec();
    std::fs::write(&db, &garbage).expect("write garbage");

    let error = Store::open(&db)
        .err()
        .expect("unopenable database must fail");
    assert!(
        matches!(error, StoreError::Corrupt),
        "unexpected error: {error:?}"
    );
    assert_eq!(error.to_string(), "store database is corrupt");
    assert_eq!(
        std::fs::read(&db).expect("read database after refusal"),
        garbage
    );
}

#[test]
fn committed_events_and_receipts_survive_unclean_restart_and_replay() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");

    let store = Store::open(&db).expect("open store");
    let committed = store
        .set_hub_name("cmd-crash", "hash-crash", "Durable", 100)
        .expect("commit command");
    let extra_seq = store
        .append_event(event(
            "after_command",
            200,
            EventRefs::default(),
            EventPayload::default(),
        ))
        .expect("append event");
    assert_eq!(extra_seq, 2);
    drop(store);

    {
        let conn = Connection::open(&db).expect("direct open");
        let marker: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![META_CLEAN_SHUTDOWN],
                |row| row.get(0),
            )
            .optional()
            .expect("marker read");
        assert_eq!(marker, None, "unclean restart must observe no marker");
    }

    let reopened = Store::open(&db).expect("reopen after unclean restart");
    assert!(!reopened.prior_clean_shutdown());
    let snapshot = reopened.snapshot().expect("snapshot after restart");
    assert_eq!(snapshot.seq, 2);
    assert_eq!(
        snapshot.settings.get("hub_name"),
        Some(&serde_json::json!("Durable"))
    );
    let events = reopened.events(&query()).expect("events after restart");
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(events[0], committed.committed_events[0]);

    let replay = reopened
        .set_hub_name("cmd-crash", "hash-crash", "Durable", 100)
        .expect("replay after restart");
    assert_eq!(replay.result, committed.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(reopened.snapshot().expect("snapshot").seq, 2);
    assert_eq!(seqs(&reopened, &query()), vec![1, 2]);

    let next = reopened
        .set_hub_name("cmd-next", "hash-next", "Next", 300)
        .expect("next command after restart");
    assert_eq!(next.committed_events[0].seq, 3);
    reopened.close_clean().expect("close clean");
}

#[test]
fn concurrent_readers_observe_monotonic_state_while_writer_commits_commands() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Arc::new(Store::open(&db).expect("open store"));

    let command_count = 60u64;
    let reader_count = 4;
    let barrier = Arc::new(Barrier::new(reader_count + 1));
    let mut readers = Vec::new();
    for _ in 0..reader_count {
        let store = Arc::clone(&store);
        let barrier = Arc::clone(&barrier);
        readers.push(thread::spawn(move || {
            barrier.wait();
            let mut last_seq = 0u64;
            for _ in 0..100 {
                let snapshot = store.snapshot().expect("snapshot");
                assert!(snapshot.seq >= last_seq);
                last_seq = snapshot.seq;
                if snapshot.seq > 0 {
                    assert!(snapshot.settings.contains_key("hub_name"));
                }
                let events = store.events(&query()).expect("events");
                for pair in events.windows(2) {
                    assert!(pair[0].seq < pair[1].seq);
                }
                if let Some(last) = events.last() {
                    assert!(last.seq >= snapshot.seq);
                } else {
                    assert_eq!(snapshot.seq, 0);
                }
            }
            last_seq
        }));
    }

    barrier.wait();
    for index in 1..=command_count {
        let command_id = format!("cmd-{index}");
        let payload_hash = format!("hash-{index}");
        let hub_name = format!("Hub {index}");
        let created_at_ms = index as i64 * 100;
        let outcome = store
            .set_hub_name(&command_id, &payload_hash, &hub_name, created_at_ms)
            .expect("command");
        assert_eq!(outcome.committed_events.len(), 1);
        assert_eq!(outcome.committed_events[0].seq, index);
        assert_eq!(
            outcome.result,
            CommandResult::HubNameSet(HubNameSet {
                hub_name: hub_name.clone(),
            })
        );

        let replay = store
            .set_hub_name(&command_id, &payload_hash, &hub_name, created_at_ms)
            .expect("replay");
        assert_eq!(replay.result, outcome.result);
        assert!(replay.committed_events.is_empty());
    }

    for handle in readers {
        let last_seq = handle.join().expect("reader thread");
        assert!(last_seq <= command_count);
    }

    let snapshot = store.snapshot().expect("final snapshot");
    assert_eq!(snapshot.seq, command_count);
    let final_hub_name = serde_json::json!(format!("Hub {command_count}"));
    assert_eq!(snapshot.settings.get("hub_name"), Some(&final_hub_name));
    let events = store.events(&query()).expect("final events");
    let actual: Vec<u64> = events.iter().map(|event| event.seq).collect();
    let expected: Vec<u64> = (1..=command_count).collect();
    assert_eq!(actual, expected);
    assert!(
        events
            .iter()
            .all(|event| event.event_type == EVENT_HUB_NAME_SET)
    );

    for index in 1..=command_count {
        let replay = store
            .set_hub_name(
                &format!("cmd-{index}"),
                &format!("hash-{index}"),
                "Ignored payload",
                index as i64 * 100,
            )
            .expect("receipt replay");
        assert_eq!(
            replay.result,
            CommandResult::HubNameSet(HubNameSet {
                hub_name: format!("Hub {index}"),
            })
        );
        assert!(replay.committed_events.is_empty());
    }
    assert_eq!(
        store.snapshot().expect("snapshot after replay").seq,
        command_count
    );
    store.close_clean().expect("close clean");
}

fn role_assignment(
    provider: Provider,
    model_id: &str,
    thinking_level: ThinkingLevel,
) -> RoleAssignment {
    RoleAssignment {
        provider,
        model_id: model_id.to_string(),
        thinking_level: Some(thinking_level),
    }
}

fn set_role_input(
    command_id: &str,
    payload_hash: &str,
    role: ModelRole,
    assignment: RoleAssignment,
    created_at_ms: i64,
) -> SetRoleOverrideInput {
    SetRoleOverrideInput {
        command_id: command_id.to_string(),
        payload_hash: payload_hash.to_string(),
        role,
        assignment,
        created_at_ms,
    }
}

fn clear_role_input(
    command_id: &str,
    payload_hash: &str,
    role: ModelRole,
    created_at_ms: i64,
) -> ClearRoleOverrideInput {
    ClearRoleOverrideInput {
        command_id: command_id.to_string(),
        payload_hash: payload_hash.to_string(),
        role,
        created_at_ms,
    }
}

fn role_changed_payload(
    role: &str,
    provider: Option<&str>,
    model_id: Option<&str>,
    thinking_level: Option<&str>,
) -> EventPayload {
    let mut fields = BTreeMap::new();
    fields.insert("role".to_string(), serde_json::json!(role));
    if let Some(provider) = provider {
        fields.insert("provider".to_string(), serde_json::json!(provider));
    }
    if let Some(model_id) = model_id {
        fields.insert("modelId".to_string(), serde_json::json!(model_id));
    }
    if let Some(thinking_level) = thinking_level {
        fields.insert(
            "thinkingLevel".to_string(),
            serde_json::json!(thinking_level),
        );
    }
    EventPayload::from_fields(fields)
}

#[test]
fn set_role_override_commits_sparse_setting_event_and_receipt() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let assignment = role_assignment(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Low);

    let outcome = store
        .set_role_override(set_role_input(
            "cmd-role-1",
            "hash-role-1",
            ModelRole::Mind,
            assignment.clone(),
            1_500,
        ))
        .expect("set role override");

    let expected_result = CommandResult::RoleOverrideSet(RoleOverrideSet {
        role: ModelRole::Mind,
        assignment: assignment.clone(),
    });
    assert_eq!(outcome.result, expected_result);
    let expected_event = StoredEvent {
        seq: 1,
        event_type: EVENT_MODEL_ROLE_CHANGED.to_string(),
        actor: EventActor {
            kind: ActorKind::Host,
        },
        created_at_ms: 1_500,
        refs: EventRefs::default(),
        payload: role_changed_payload("mind", Some("zai"), Some("glm-5.3-flashx"), Some("low")),
    };
    assert_eq!(outcome.committed_events, vec![expected_event.clone()]);

    let expected_sparse = serde_json::json!({
        "mind": {
            "provider": "zai",
            "modelId": "glm-5.3-flashx",
            "thinkingLevel": "low",
        }
    });
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 1);
    assert_eq!(snapshot.settings.get("model_roles"), Some(&expected_sparse));
    let events = store.events(&query()).expect("events");
    assert_eq!(events, vec![expected_event]);

    store.close_clean().expect("close clean");
    let conn = Connection::open(&db).expect("direct open");
    let (value_json, updated_at): (String, i64) = conn
        .query_row(
            "SELECT value_json, updated_at FROM settings WHERE key = 'model_roles'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("settings row");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&value_json).expect("stored JSON"),
        expected_sparse
    );
    assert_eq!(updated_at, 1_500);
    let (payload_hash, result_json): (String, String) = conn
        .query_row(
            "SELECT payload_hash, result_json FROM command_receipts WHERE command_id = 'cmd-role-1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("receipt row");
    assert_eq!(payload_hash, "hash-role-1");
    assert_eq!(
        serde_json::from_str::<CommandResult>(&result_json).expect("stored result"),
        expected_result
    );
}

#[test]
fn clear_role_override_removes_only_that_role_and_keeps_others() {
    let dir = tempdir().expect("tempdir");
    let store = Store::open(&dir.path().join("hub.db")).expect("open store");
    let mind = role_assignment(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Low);
    let drone = role_assignment(
        Provider::Deepseek,
        "deepseek-v4-flash",
        ThinkingLevel::Medium,
    );

    store
        .set_role_override(set_role_input(
            "cmd-set-mind",
            "hash-set-mind",
            ModelRole::Mind,
            mind,
            100,
        ))
        .expect("set mind");
    store
        .set_role_override(set_role_input(
            "cmd-set-drone",
            "hash-set-drone",
            ModelRole::Drone,
            drone.clone(),
            200,
        ))
        .expect("set drone");

    let cleared = store
        .clear_role_override(clear_role_input(
            "cmd-clear-mind",
            "hash-clear-mind",
            ModelRole::Mind,
            300,
        ))
        .expect("clear mind");
    assert_eq!(
        cleared.result,
        CommandResult::RoleOverrideCleared(RoleOverrideCleared {
            role: ModelRole::Mind,
        })
    );
    assert_eq!(cleared.committed_events.len(), 1);
    assert_eq!(
        cleared.committed_events[0].event_type,
        EVENT_MODEL_ROLE_CHANGED
    );
    assert_eq!(
        cleared.committed_events[0].payload,
        role_changed_payload("mind", None, None, None)
    );

    let snapshot = store.snapshot().expect("snapshot after clearing mind");
    assert_eq!(snapshot.seq, 3);
    assert_eq!(
        snapshot.settings.get("model_roles"),
        Some(&serde_json::json!({
            "drone": {
                "provider": "deepseek",
                "modelId": "deepseek-v4-flash",
                "thinkingLevel": "medium",
            }
        }))
    );

    let cleared_drone = store
        .clear_role_override(clear_role_input(
            "cmd-clear-drone",
            "hash-clear-drone",
            ModelRole::Drone,
            400,
        ))
        .expect("clear drone");
    assert_eq!(
        cleared_drone.committed_events[0].payload,
        role_changed_payload("drone", None, None, None)
    );
    assert_eq!(
        store
            .snapshot()
            .expect("snapshot empty")
            .settings
            .get("model_roles"),
        Some(&serde_json::json!({}))
    );

    // Clearing an already unset role succeeds as a no-op with no event or writes.
    let cleared_unset = store
        .clear_role_override(clear_role_input(
            "cmd-clear-mind-again",
            "hash-clear-mind-again",
            ModelRole::Mind,
            500,
        ))
        .expect("clear unset role");
    assert_eq!(
        cleared_unset.result,
        CommandResult::RoleOverrideCleared(RoleOverrideCleared {
            role: ModelRole::Mind,
        })
    );
    assert!(cleared_unset.committed_events.is_empty());
    let snapshot = store.snapshot().expect("snapshot still empty");
    assert_eq!(snapshot.seq, 4);
    assert_eq!(
        snapshot.settings.get("model_roles"),
        Some(&serde_json::json!({}))
    );
    assert_eq!(seqs(&store, &query()), vec![1, 2, 3, 4]);
    store.close_clean().expect("close clean");
}

#[test]
fn clear_unset_role_override_records_receipt_without_settings_or_event_and_replays() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let cleared = store
        .clear_role_override(clear_role_input(
            "cmd-clear-unset",
            "hash-clear-unset",
            ModelRole::Mind,
            100,
        ))
        .expect("clear unset role");
    let expected_result = CommandResult::RoleOverrideCleared(RoleOverrideCleared {
        role: ModelRole::Mind,
    });
    assert_eq!(cleared.result, expected_result);
    assert!(cleared.committed_events.is_empty());
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 0);
    assert!(!snapshot.settings.contains_key("model_roles"));
    assert!(store.events(&query()).expect("events").is_empty());

    let replay = store
        .clear_role_override(clear_role_input(
            "cmd-clear-unset",
            "hash-clear-unset",
            ModelRole::Drone,
            999,
        ))
        .expect("replay unset clear");
    assert_eq!(replay.result, expected_result);
    assert!(replay.committed_events.is_empty());
    let conflict = store
        .clear_role_override(clear_role_input(
            "cmd-clear-unset",
            "hash-other",
            ModelRole::Mind,
            200,
        ))
        .expect_err("different payload conflicts");
    assert!(matches!(conflict, StoreError::Conflict));

    let snapshot = store.snapshot().expect("snapshot after replay");
    assert_eq!(snapshot.seq, 0);
    assert!(!snapshot.settings.contains_key("model_roles"));
    assert!(store.events(&query()).expect("events").is_empty());
    store.close_clean().expect("close clean");
    let conn = Connection::open(&db).expect("direct open");
    let (payload_hash, result_json): (String, String) = conn
        .query_row(
            "SELECT payload_hash, result_json FROM command_receipts WHERE command_id = 'cmd-clear-unset'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("receipt row");
    assert_eq!(payload_hash, "hash-clear-unset");
    assert_eq!(
        serde_json::from_str::<CommandResult>(&result_json).expect("stored result"),
        expected_result
    );
}

#[test]
fn role_override_replays_and_conflicts_without_writing() {
    let dir = tempdir().expect("tempdir");
    let store = Store::open(&dir.path().join("hub.db")).expect("open store");
    let mind = role_assignment(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Low);
    let first = store
        .set_role_override(set_role_input(
            "cmd-replay",
            "hash-a",
            ModelRole::Mind,
            mind.clone(),
            100,
        ))
        .expect("first set");
    assert_eq!(first.committed_events.len(), 1);

    let replay = store
        .set_role_override(set_role_input(
            "cmd-replay",
            "hash-a",
            ModelRole::Drone,
            role_assignment(Provider::Deepseek, "deepseek-v4-flash", ThinkingLevel::High),
            999,
        ))
        .expect("replay set");
    assert_eq!(replay.result, first.result);
    assert!(replay.committed_events.is_empty());

    let conflict = store
        .set_role_override(set_role_input(
            "cmd-replay",
            "hash-b",
            ModelRole::Mind,
            mind.clone(),
            200,
        ))
        .expect_err("different payload conflicts");
    assert!(matches!(conflict, StoreError::Conflict));
    assert_eq!(conflict.to_string(), "command id conflict");

    let snapshot = store.snapshot().expect("snapshot unchanged");
    assert_eq!(snapshot.seq, 1);
    assert_eq!(
        snapshot.settings.get("model_roles"),
        Some(&serde_json::json!({
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "low",
            }
        }))
    );
    assert_eq!(seqs(&store, &query()), vec![1]);

    let cleared = store
        .clear_role_override(clear_role_input(
            "cmd-clear-replay",
            "hash-clear-a",
            ModelRole::Mind,
            300,
        ))
        .expect("clear");
    let clear_replay = store
        .clear_role_override(clear_role_input(
            "cmd-clear-replay",
            "hash-clear-a",
            ModelRole::Drone,
            999,
        ))
        .expect("clear replay");
    assert_eq!(clear_replay.result, cleared.result);
    assert!(clear_replay.committed_events.is_empty());
    let clear_conflict = store
        .clear_role_override(clear_role_input(
            "cmd-clear-replay",
            "hash-clear-b",
            ModelRole::Mind,
            400,
        ))
        .expect_err("clear conflict");
    assert!(matches!(clear_conflict, StoreError::Conflict));
    assert_eq!(seqs(&store, &query()), vec![1, 2]);

    store.close_clean().expect("close clean");
    let conn = Connection::open(dir.path().join("hub.db")).expect("direct open");
    let receipt_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM command_receipts", [], |row| {
            row.get(0)
        })
        .expect("receipt count");
    assert_eq!(receipt_count, 2);
}

#[test]
fn role_override_refuses_malformed_persisted_settings_without_writes() {
    let dir = tempdir().expect("tempdir");
    let store = Store::open(&dir.path().join("hub.db")).expect("open store");
    store
        .set_setting("model_roles", r#""SENTINEL""#, 10)
        .expect("seed malformed setting");

    let error = store
        .set_role_override(set_role_input(
            "cmd-set",
            "hash-set",
            ModelRole::Mind,
            role_assignment(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Low),
            100,
        ))
        .expect_err("malformed model_roles refuses set");
    assert!(matches!(error, StoreError::InvalidInput(_)));

    let clear_error = store
        .clear_role_override(clear_role_input(
            "cmd-clear",
            "hash-clear",
            ModelRole::Mind,
            200,
        ))
        .expect_err("malformed model_roles refuses clear");
    assert!(matches!(clear_error, StoreError::InvalidInput(_)));

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 0);
    assert_eq!(
        snapshot.settings.get("model_roles"),
        Some(&serde_json::json!("SENTINEL"))
    );
    assert!(store.events(&query()).expect("events").is_empty());

    // A structurally valid object with an unknown role is equally malformed.
    store
        .set_setting(
            "model_roles",
            r#"{"bogus":{"provider":"zai","modelId":"glm-5.3-flashx","thinkingLevel":"low"}}"#,
            20,
        )
        .expect("seed unknown role");
    let unknown_role = store
        .clear_role_override(clear_role_input(
            "cmd-clear-2",
            "hash-clear-2",
            ModelRole::Mind,
            300,
        ))
        .expect_err("unknown stored role refuses clear");
    assert!(matches!(unknown_role, StoreError::InvalidInput(_)));
    assert_eq!(store.snapshot().expect("snapshot").seq, 0);

    store.close_clean().expect("close clean");
    let conn = Connection::open(dir.path().join("hub.db")).expect("direct open");
    let receipt_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM command_receipts", [], |row| {
            row.get(0)
        })
        .expect("receipt count");
    assert_eq!(receipt_count, 0);
}

#[test]
fn role_override_refuses_invalid_fields_before_writer() {
    let dir = tempdir().expect("tempdir");
    let store = Store::open(&dir.path().join("hub.db")).expect("open store");
    let assignment = role_assignment(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Low);

    for input in [
        set_role_input("", "hash", ModelRole::Mind, assignment.clone(), 100),
        set_role_input("cmd", "", ModelRole::Mind, assignment.clone(), 100),
        set_role_input("cmd", "hash", ModelRole::Mind, assignment.clone(), -1),
    ] {
        assert!(matches!(
            store.set_role_override(input),
            Err(StoreError::InvalidInput(_))
        ));
    }
    for input in [
        clear_role_input("", "hash", ModelRole::Mind, 100),
        clear_role_input("cmd", "", ModelRole::Mind, 100),
        clear_role_input("cmd", "hash", ModelRole::Mind, -1),
    ] {
        assert!(matches!(
            store.clear_role_override(input),
            Err(StoreError::InvalidInput(_))
        ));
    }

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 0);
    assert!(snapshot.settings.is_empty());
    assert!(store.events(&query()).expect("events").is_empty());
    store.close_clean().expect("close clean");
    let conn = Connection::open(dir.path().join("hub.db")).expect("direct open");
    let receipt_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM command_receipts", [], |row| {
            row.get(0)
        })
        .expect("receipt count");
    assert_eq!(receipt_count, 0);
}

#[test]
fn role_override_settings_and_receipts_survive_reopen() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let mind = role_assignment(Provider::Zai, "glm-5.3-flashx", ThinkingLevel::Low);
    let first = store
        .set_role_override(set_role_input(
            "cmd-persist",
            "hash-persist",
            ModelRole::Mind,
            mind.clone(),
            100,
        ))
        .expect("set override");
    store.close_clean().expect("close clean");

    let reopened = Store::open(&db).expect("reopen store");
    let snapshot = reopened.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, 1);
    assert_eq!(
        snapshot.settings.get("model_roles"),
        Some(&serde_json::json!({
            "mind": {
                "provider": "zai",
                "modelId": "glm-5.3-flashx",
                "thinkingLevel": "low",
            }
        }))
    );
    let replay = reopened
        .set_role_override(set_role_input(
            "cmd-persist",
            "hash-persist",
            ModelRole::Mind,
            mind,
            100,
        ))
        .expect("replay after reopen");
    assert_eq!(replay.result, first.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(seqs(&reopened, &query()), vec![1]);

    let cleared = reopened
        .clear_role_override(clear_role_input(
            "cmd-clear-persist",
            "hash-clear-persist",
            ModelRole::Mind,
            200,
        ))
        .expect("clear override");
    assert_eq!(cleared.committed_events.len(), 1);
    reopened.close_clean().expect("close clean");

    let reopened_again = Store::open(&db).expect("reopen after clear");
    assert_eq!(reopened_again.snapshot().expect("snapshot").seq, 2);
    assert_eq!(
        reopened_again
            .snapshot()
            .expect("snapshot")
            .settings
            .get("model_roles"),
        Some(&serde_json::json!({}))
    );
    let clear_replay = reopened_again
        .clear_role_override(clear_role_input(
            "cmd-clear-persist",
            "hash-clear-persist",
            ModelRole::Mind,
            200,
        ))
        .expect("clear replay after reopen");
    assert_eq!(clear_replay.result, cleared.result);
    assert!(clear_replay.committed_events.is_empty());
    reopened_again.close_clean().expect("close clean");
}

#[test]
fn typed_store_errors_use_sanitized_display_text() {
    for error in [
        StoreError::Corrupt,
        StoreError::MigrationFailed { version: 2 },
    ] {
        let message = error.to_string();
        assert!(!message.is_empty());
        assert!(!message.contains('/'));
        assert!(!message.to_ascii_lowercase().contains("sqlite"));
        assert!(!message.contains("SELECT"));
        assert!(!message.contains("PRAGMA"));
        assert!(std::error::Error::source(&error).is_none());
    }
    assert_eq!(StoreError::Corrupt.to_string(), "store database is corrupt");
    assert_eq!(
        StoreError::MigrationFailed { version: 2 }.to_string(),
        "database migration 2 failed"
    );
}
