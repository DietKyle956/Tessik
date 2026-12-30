use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use tempfile::tempdir;
use tessik_contract::{
    ActorKind, EVENT_SESSION_RENEWED, EventActor, EventPayload, SessionKind, SessionRenewedPayload,
    SessionRenewedReason, SessionRenewedResumeFailure,
};
use tessik_core::{
    OpenSessionRecord, RenewSessionRecord, SessionLedger, SessionLedgerError, SessionRecord,
    SessionRowStatus, new_session_id,
};
use tessik_store::{EventsQuery, SUPPORTED_SCHEMA_VERSION, Store, StoreError};

const CREATED_AT_MS: i64 = 1_700_000_000_000;
const RENEWED_AT_MS: i64 = 1_700_000_001_000;

fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

fn hash(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn open_record(id: u128) -> OpenSessionRecord {
    OpenSessionRecord {
        id: entity(id),
        kind: SessionKind::Drone,
        drone_id: Some(entity(900)),
        session_dir: "session-directory".to_string(),
        native_session_file: format!("native-{id}.jsonl"),
        stamp: hash('a'),
        prompt_hash: hash('b'),
        tools_hash: hash('c'),
        cwd: "/tmp/tessik work".to_string(),
        created_at_ms: CREATED_AT_MS,
    }
}

fn renew_record(previous: u128, id: u128, reason: SessionRenewedReason) -> RenewSessionRecord {
    RenewSessionRecord {
        previous_session_id: entity(previous),
        id: entity(id),
        kind: SessionKind::Mind,
        session_dir: "session-directory".to_string(),
        native_session_file: format!("native-{id}.jsonl"),
        stamp: hash('d'),
        prompt_hash: hash('e'),
        tools_hash: hash('f'),
        cwd: "/tmp/tessik work/next".to_string(),
        reason,
        resume_failure: None,
        created_at_ms: RENEWED_AT_MS,
    }
}

fn query() -> EventsQuery {
    EventsQuery {
        limit: 100,
        ..EventsQuery::default()
    }
}

fn session_row_count(db: &std::path::Path) -> i64 {
    let conn = Connection::open(db).expect("direct open");
    conn.query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
        .expect("session count")
}

fn event_row_count(db: &std::path::Path) -> i64 {
    let conn = Connection::open(db).expect("direct open");
    conn.query_row(
        "SELECT COUNT(*) FROM events WHERE type = 'session_renewed'",
        [],
        |row| row.get(0),
    )
    .expect("event count")
}

#[test]
fn migration_v7_creates_sessions_table_constraints_and_indexes() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));
    assert_eq!(SUPPORTED_SCHEMA_VERSION, 11);

    let mut stmt = conn
        .prepare("PRAGMA table_info(sessions)")
        .expect("table info");
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get(1))
        .expect("columns")
        .collect::<Result<_, _>>()
        .expect("column names");
    assert_eq!(
        columns,
        vec![
            "id",
            "kind",
            "drone_id",
            "session_dir",
            "native_session_file",
            "stamp",
            "prompt_hash",
            "tools_hash",
            "cwd",
            "status",
            "created_at",
            "updated_at",
            "closed_at",
        ]
    );

    for index in [
        "idx_sessions_status",
        "idx_sessions_drone",
        "idx_sessions_one_open_per_dir",
    ] {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                params![index],
                |row| row.get(0),
            )
            .expect("index lookup");
        assert_eq!(count, 1, "missing index {index}");
    }

    let insert_sql = "INSERT INTO sessions (id, kind, drone_id, session_dir, native_session_file, \
         stamp, prompt_hash, tools_hash, cwd, status, created_at, updated_at, closed_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)";
    let good_hash = hash('a');
    let bad_upper_hash = "A".repeat(64);
    assert!(
        conn.execute(
            insert_sql,
            params![
                "s1",
                "mind",
                Option::<String>::None,
                "dir",
                "file.jsonl",
                good_hash,
                good_hash,
                good_hash,
                "/work",
                "open",
                0i64,
                0i64,
                Option::<i64>::None,
            ]
        )
        .is_ok()
    );
    // Primary key uniqueness.
    assert!(
        conn.execute(
            insert_sql,
            params![
                "s1",
                "mind",
                Option::<String>::None,
                "dir",
                "file.jsonl",
                good_hash,
                good_hash,
                good_hash,
                "/work",
                "open",
                0i64,
                0i64,
                Option::<i64>::None,
            ]
        )
        .is_err()
    );
    // At most one open row per session_dir.
    assert!(
        conn.execute(
            insert_sql,
            params![
                "s-open-dup",
                "mind",
                Option::<String>::None,
                "dir",
                "other.jsonl",
                good_hash,
                good_hash,
                good_hash,
                "/work",
                "open",
                0i64,
                0i64,
                Option::<i64>::None,
            ]
        )
        .is_err(),
        "duplicate open row for the same session_dir must be refused"
    );
    let cases: Vec<(&str, &str, &str)> = vec![
        ("s2", "bad", "kind"),
        ("s3", "mind", "bad status"),
        ("s4", "mind", "bad session_dir"),
        ("s5", "mind", "bad hash"),
        ("s6", "mind", "bad timestamps"),
        ("s7", "mind", "open with closed_at"),
        ("s8", "mind", "closed without closed_at"),
        ("s9", "mind", "closed before created"),
        ("s10", "mind", "empty cwd"),
        ("s11", "mind", "empty native file"),
        ("s12", "mind", "empty id"),
        ("s13", "mind", "empty drone id"),
    ];
    for (id, kind, case) in cases {
        let mut row_id = id;
        let mut drone_id: Option<&str> = None;
        let unique_dir = format!("dir-{id}");
        let mut session_dir = unique_dir.as_str();
        let mut native = "file.jsonl";
        let mut stamp = good_hash.as_str();
        let prompt_hash = good_hash.as_str();
        let tools_hash = good_hash.as_str();
        let mut cwd = "/work";
        let mut status = "open";
        let mut created = 0i64;
        let mut updated = 0i64;
        let mut closed: Option<i64> = None;
        match case {
            "bad status" => status = "paused",
            "bad session_dir" => session_dir = "../escape",
            "bad hash" => stamp = bad_upper_hash.as_str(),
            "bad timestamps" => updated = -1,
            "open with closed_at" => closed = Some(0),
            "closed without closed_at" => status = "closed",
            "closed before created" => {
                status = "closed";
                created = 10;
                updated = 10;
                closed = Some(9);
            }
            "empty cwd" => cwd = "",
            "empty native file" => native = "",
            "empty id" => row_id = "",
            "empty drone id" => drone_id = Some(""),
            _ => {}
        }
        assert!(
            conn.execute(
                insert_sql,
                params![
                    row_id,
                    kind,
                    drone_id,
                    session_dir,
                    native,
                    stamp,
                    prompt_hash,
                    tools_hash,
                    cwd,
                    status,
                    created,
                    updated,
                    closed,
                ]
            )
            .is_err(),
            "case {case} must be refused"
        );
    }
    // Valid closed row passes.
    assert!(
        conn.execute(
            insert_sql,
            params![
                "closed-ok",
                "drone",
                Some("drone-1"),
                "dir",
                "file.jsonl",
                good_hash,
                good_hash,
                good_hash,
                "/work",
                "closed",
                5i64,
                10i64,
                Some(7i64),
            ]
        )
        .is_ok()
    );
}

#[test]
fn open_and_get_session_roundtrip_and_survive_reopen() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let input = open_record(1);
    let stored = store.open_session(input.clone()).expect("open session");
    assert_eq!(
        stored,
        SessionRecord {
            id: input.id.clone(),
            kind: input.kind,
            drone_id: input.drone_id.clone(),
            session_dir: input.session_dir.clone(),
            native_session_file: input.native_session_file.clone(),
            stamp: input.stamp.clone(),
            prompt_hash: input.prompt_hash.clone(),
            tools_hash: input.tools_hash.clone(),
            cwd: input.cwd.clone(),
            status: SessionRowStatus::Open,
            created_at_ms: CREATED_AT_MS,
            updated_at_ms: CREATED_AT_MS,
            closed_at_ms: None,
        }
    );
    assert_eq!(
        store.get_session(&input.id).expect("get"),
        Some(stored.clone())
    );
    assert_eq!(store.get_session(&entity(404)).expect("missing"), None);
    assert_eq!(
        store.events(&query()).expect("events").len(),
        0,
        "initial open writes no session_renewed event"
    );

    store.close_clean().expect("close");
    let reopened = Store::open(&db).expect("reopen");
    assert_eq!(
        reopened.get_session(&input.id).expect("get after reopen"),
        Some(stored)
    );
    assert_eq!(session_row_count(&db), 1);
    assert_eq!(event_row_count(&db), 0);
}

#[test]
fn renew_closes_previous_opens_new_and_writes_one_renewed_event() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let previous_input = open_record(1);
    let previous = store
        .open_session(previous_input.clone())
        .expect("open previous");

    let renewal = renew_record(1, 2, SessionRenewedReason::PromptChanged);
    let outcome = store.renew_session(renewal.clone()).expect("renew");

    assert_eq!(outcome.previous.status, SessionRowStatus::Closed);
    assert_eq!(outcome.previous.created_at_ms, CREATED_AT_MS);
    assert_eq!(outcome.previous.updated_at_ms, RENEWED_AT_MS);
    assert_eq!(outcome.previous.closed_at_ms, Some(RENEWED_AT_MS));
    assert_eq!(outcome.previous.id, previous.id);
    assert_eq!(outcome.previous.session_dir, previous.session_dir);
    assert_eq!(
        outcome.previous.native_session_file,
        previous.native_session_file
    );
    assert_eq!(outcome.previous.stamp, previous.stamp);
    assert_eq!(outcome.previous.prompt_hash, previous.prompt_hash);
    assert_eq!(outcome.previous.tools_hash, previous.tools_hash);
    assert_eq!(outcome.previous.cwd, previous.cwd);
    assert_eq!(outcome.previous.drone_id, previous.drone_id);

    assert_eq!(outcome.current.id, renewal.id);
    assert_eq!(outcome.current.kind, renewal.kind);
    assert_eq!(outcome.current.drone_id, previous.drone_id);
    assert_eq!(outcome.current.session_dir, renewal.session_dir);
    assert_eq!(
        outcome.current.native_session_file,
        renewal.native_session_file
    );
    assert_eq!(outcome.current.stamp, renewal.stamp);
    assert_eq!(outcome.current.prompt_hash, renewal.prompt_hash);
    assert_eq!(outcome.current.tools_hash, renewal.tools_hash);
    assert_eq!(outcome.current.cwd, renewal.cwd);
    assert_eq!(outcome.current.status, SessionRowStatus::Open);
    assert_eq!(outcome.current.created_at_ms, RENEWED_AT_MS);
    assert_eq!(outcome.current.updated_at_ms, RENEWED_AT_MS);
    assert_eq!(outcome.current.closed_at_ms, None);

    assert_eq!(
        store.get_session(&previous.id).expect("get previous"),
        Some(outcome.previous.clone())
    );
    assert_eq!(
        store.get_session(&renewal.id).expect("get current"),
        Some(outcome.current.clone())
    );

    let events = store.events(&query()).expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(outcome.committed_events.len(), 1);
    assert_eq!(outcome.committed_events[0].seq, events[0].seq);
    assert_eq!(
        outcome.committed_events[0].event_type,
        EVENT_SESSION_RENEWED
    );
    assert_eq!(outcome.committed_events[0].payload, events[0].payload);
    let event = &events[0];
    assert_eq!(event.seq, 1);
    assert_eq!(event.event_type, EVENT_SESSION_RENEWED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, RENEWED_AT_MS);
    assert_eq!(event.refs.session_id.as_deref(), Some(renewal.id.as_str()));
    assert_eq!(event.refs.drone_id, previous.drone_id);
    assert_eq!(event.refs.project_id, None);
    assert_eq!(event.refs.task_id, None);
    assert_eq!(event.refs.card_id, None);
    let expected_payload: BTreeMap<String, serde_json::Value> = BTreeMap::from([
        (
            "previousSessionId".to_string(),
            serde_json::Value::String(previous.id.clone()),
        ),
        (
            "sessionId".to_string(),
            serde_json::Value::String(renewal.id.clone()),
        ),
        (
            "reason".to_string(),
            serde_json::Value::String("prompt_changed".to_string()),
        ),
    ]);
    assert_eq!(event.payload.fields, expected_payload);

    assert_eq!(session_row_count(&db), 2);
    assert_eq!(event_row_count(&db), 1);
}

#[test]
fn renew_records_each_reason_wire_value_and_increments_seq() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.open_session(open_record(1)).expect("open");
    let reasons = [
        SessionRenewedReason::PromptChanged,
        SessionRenewedReason::ToolsChanged,
        SessionRenewedReason::WorktreeChanged,
        SessionRenewedReason::FileMissing,
        SessionRenewedReason::FileCorrupt,
        SessionRenewedReason::ContextOverflow,
    ];
    for (index, reason) in reasons.iter().enumerate() {
        let previous = index as u128 + 1;
        let next = previous + 1;
        store
            .renew_session(renew_record(previous, next, *reason))
            .expect("renew");
    }
    let events = store.events(&query()).expect("events");
    assert_eq!(events.len(), reasons.len());
    let mut expected_reasons = vec![
        "prompt_changed",
        "tools_changed",
        "worktree_changed",
        "file_missing",
        "file_corrupt",
        "context_overflow",
    ];
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.seq, index as u64 + 1);
        assert_eq!(event.event_type, EVENT_SESSION_RENEWED);
        assert_eq!(
            event.payload.fields.get("reason"),
            Some(&serde_json::Value::String(
                expected_reasons.remove(0).to_string()
            ))
        );
        assert_eq!(
            event
                .payload
                .fields
                .get("sessionId")
                .and_then(|v| v.as_str()),
            Some(entity(index as u128 + 2).as_str())
        );
        assert_eq!(event.refs.session_id, Some(entity(index as u128 + 2)));
    }
    assert_eq!(session_row_count(&db), 7);
}

#[test]
fn renewals_refuse_invalid_targets_and_leave_state_unchanged() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.open_session(open_record(1)).expect("open previous");
    let mut other = open_record(2);
    other.session_dir = "other-directory".to_string();
    store.open_session(other).expect("open other");

    let assert_unchanged = || {
        assert_eq!(session_row_count(&db), 2);
        assert_eq!(event_row_count(&db), 0);
        let first = store.get_session(&entity(1)).expect("get").expect("row");
        assert_eq!(first.status, SessionRowStatus::Open);
        assert_eq!(first.closed_at_ms, None);
    };

    // Missing previous session.
    let missing = store.renew_session(renew_record(404, 5, SessionRenewedReason::PromptChanged));
    assert!(matches!(missing, Err(StoreError::NotFound)));
    assert_unchanged();

    // Duplicate new id.
    let duplicate = store.renew_session(renew_record(1, 2, SessionRenewedReason::PromptChanged));
    assert!(matches!(
        duplicate,
        Err(StoreError::Session(SessionLedgerError::DuplicateId))
    ));
    assert_unchanged();

    // Session directory mismatch.
    let mut mismatch = renew_record(1, 5, SessionRenewedReason::PromptChanged);
    mismatch.session_dir = "another-directory".to_string();
    let mismatch = store.renew_session(mismatch);
    assert!(matches!(
        mismatch,
        Err(StoreError::Session(SessionLedgerError::SessionDirMismatch))
    ));
    assert_unchanged();

    // Reused previous id.
    let mut same_id = renew_record(1, 1, SessionRenewedReason::PromptChanged);
    same_id.id = entity(1);
    let same_id = store.renew_session(same_id);
    assert!(matches!(
        same_id,
        Err(StoreError::Session(SessionLedgerError::SessionIdUnchanged))
    ));
    assert_unchanged();

    // Invalid hash, empty fields, unsafe directory, negative timestamp.
    let mut bad_hash = renew_record(1, 5, SessionRenewedReason::PromptChanged);
    bad_hash.prompt_hash = "B".repeat(64);
    assert!(matches!(
        store.renew_session(bad_hash),
        Err(StoreError::Session(SessionLedgerError::InvalidPromptHash))
    ));
    assert_unchanged();

    let mut empty_cwd = renew_record(1, 5, SessionRenewedReason::PromptChanged);
    empty_cwd.cwd = String::new();
    assert!(matches!(
        store.renew_session(empty_cwd),
        Err(StoreError::Session(SessionLedgerError::InvalidCwd))
    ));
    assert_unchanged();

    let mut unsafe_dir = renew_record(1, 5, SessionRenewedReason::PromptChanged);
    unsafe_dir.session_dir = "../escape".to_string();
    assert!(matches!(
        store.renew_session(unsafe_dir),
        Err(StoreError::Session(SessionLedgerError::InvalidSessionDir))
    ));
    assert_unchanged();

    let mut negative_time = renew_record(1, 5, SessionRenewedReason::PromptChanged);
    negative_time.created_at_ms = -1;
    assert!(matches!(
        store.renew_session(negative_time),
        Err(StoreError::Session(SessionLedgerError::InvalidTimestamp))
    ));
    assert_unchanged();

    // Invalid open inputs are refused before writing.
    let mut bad_open = open_record(5);
    bad_open.session_dir = "nested/dir".to_string();
    assert!(matches!(
        store.open_session(bad_open),
        Err(StoreError::Session(SessionLedgerError::InvalidSessionDir))
    ));
    assert_unchanged();

    // Successful renewal then renewing the now-closed previous row fails.
    let ok = store
        .renew_session(renew_record(1, 5, SessionRenewedReason::PromptChanged))
        .expect("renew");
    assert_eq!(ok.previous.status, SessionRowStatus::Closed);
    assert_eq!(session_row_count(&db), 3);
    assert_eq!(event_row_count(&db), 1);

    let closed_previous =
        store.renew_session(renew_record(1, 6, SessionRenewedReason::FileMissing));
    assert!(matches!(
        closed_previous,
        Err(StoreError::Session(SessionLedgerError::PreviousNotOpen))
    ));
    assert_eq!(session_row_count(&db), 3);
    assert_eq!(event_row_count(&db), 1);
    let row = store
        .get_session(&entity(1))
        .expect("get")
        .expect("closed row retained");
    assert_eq!(row.status, SessionRowStatus::Closed);
    assert_eq!(row.closed_at_ms, Some(RENEWED_AT_MS));
    // Closed rows stay visible through get_session.
    assert_eq!(
        store
            .get_session(&entity(5))
            .expect("get current")
            .expect("row")
            .status,
        SessionRowStatus::Open
    );
}

#[test]
fn renewal_failure_rolls_back_previous_close_new_row_and_event() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let previous_id;
    {
        let store = Store::open(&db).expect("open store");
        let previous = store.open_session(open_record(1)).expect("open");
        previous_id = previous.id;
        store.close_clean().expect("close");
    }
    {
        let conn = Connection::open(&db).expect("direct open");
        conn.execute_batch(
            "CREATE TRIGGER fail_session_renewed_event \
             BEFORE INSERT ON events WHEN NEW.type = 'session_renewed' \
             BEGIN SELECT RAISE(ABORT, 'event failure'); END;",
        )
        .expect("install failure trigger");
    }
    let store = Store::open(&db).expect("reopen store");

    let failed = store.renew_session(renew_record(1, 2, SessionRenewedReason::ToolsChanged));
    assert!(failed.is_err(), "event insert failure must fail renewal");

    let previous = store
        .get_session(&previous_id)
        .expect("get previous")
        .expect("previous row");
    assert_eq!(previous.status, SessionRowStatus::Open);
    assert_eq!(previous.updated_at_ms, CREATED_AT_MS);
    assert_eq!(previous.closed_at_ms, None);
    assert_eq!(store.get_session(&entity(2)).expect("get new"), None);
    assert_eq!(session_row_count(&db), 1);
    assert_eq!(event_row_count(&db), 0);
}

#[test]
fn session_error_display_is_sanitized() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.open_session(open_record(1)).expect("open");

    let mut renewal = renew_record(1, 2, SessionRenewedReason::PromptChanged);
    let secret_prompt = "SECRET_PROMPT_TEXT";
    let path = "/home/private/secret/path";
    renewal.prompt_hash = format!("{secret_prompt}{}", hash('x'));
    renewal.cwd = path.to_string();
    renewal.session_dir = path.to_string();
    let error = store.renew_session(renewal).expect_err("invalid renewal");
    let text = error.to_string();
    assert!(!text.contains(secret_prompt));
    assert!(!text.contains(path));
    assert!(!text.contains("SELECT"));

    let missing = store
        .renew_session(renew_record(404, 3, SessionRenewedReason::PromptChanged))
        .expect_err("missing previous");
    let text = missing.to_string();
    assert!(!text.contains("SELECT"));
    assert!(!text.contains("sessions"));

    let invalid_get = store.get_session("").expect_err("empty id");
    assert!(matches!(
        invalid_get,
        StoreError::Session(SessionLedgerError::InvalidId)
    ));
}

#[test]
fn store_is_usable_as_dyn_session_ledger_and_new_ids_are_v7() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let ledger: &dyn SessionLedger = &store;

    let fresh_id = new_session_id();
    assert_eq!(fresh_id, fresh_id.to_ascii_lowercase());
    assert_eq!(
        uuid::Uuid::parse_str(&fresh_id)
            .expect("uuid")
            .get_version_num(),
        7
    );

    let mut input = open_record(1);
    input.id = fresh_id.clone();
    let opened = ledger.open_session(input.clone()).expect("open");
    assert_eq!(opened.id, fresh_id);
    let fetched = ledger.get_session(&fresh_id).expect("get").expect("record");
    assert_eq!(fetched, opened);

    let mut renewal = renew_record(1, 2, SessionRenewedReason::WorktreeChanged);
    renewal.previous_session_id = fresh_id.clone();
    let outcome = ledger.renew_session(renewal).expect("renew");
    assert_eq!(outcome.previous.id, fresh_id);
    assert_eq!(outcome.current.status, SessionRowStatus::Open);

    assert_eq!(ledger.get_session(&entity(404)).expect("missing"), None);
    assert_eq!(
        ledger
            .renew_session(renew_record(404, 9, SessionRenewedReason::PromptChanged))
            .expect_err("missing previous"),
        SessionLedgerError::NotFound
    );
    let mut invalid = open_record(9);
    invalid.stamp = "z".repeat(64);
    assert_eq!(
        ledger.open_session(invalid).expect_err("bad stamp"),
        SessionLedgerError::InvalidStamp
    );
    let mut conflicting = open_record(2);
    conflicting.id = outcome.current.id.clone();
    assert_eq!(
        ledger.open_session(conflicting).expect_err("duplicate"),
        SessionLedgerError::DuplicateId
    );
}

#[test]
fn open_session_lookup_by_dir_returns_current_row_and_ignores_closed() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let mut input = open_record(1);
    input.session_dir = "lookup-directory".to_string();
    let opened = store.open_session(input.clone()).expect("open");
    assert_eq!(
        store
            .get_open_session_by_dir(&input.session_dir)
            .expect("lookup open"),
        Some(opened.clone())
    );
    assert_eq!(
        store
            .get_open_session_by_dir("missing-directory")
            .expect("lookup missing"),
        None
    );
    for invalid in ["", ".", "..", "a/b", "a\\b", "bad\nname"] {
        assert!(matches!(
            store.get_open_session_by_dir(invalid),
            Err(StoreError::Session(SessionLedgerError::InvalidSessionDir))
        ));
    }
    let ledger: &dyn SessionLedger = &store;
    assert_eq!(
        ledger
            .get_open_session_by_dir(&input.session_dir)
            .expect("ledger lookup"),
        Some(opened.clone())
    );

    let mut renewal = renew_record(1, 2, SessionRenewedReason::PromptChanged);
    renewal.session_dir = input.session_dir.clone();
    let outcome = store.renew_session(renewal).expect("renew");
    let current = store
        .get_open_session_by_dir(&input.session_dir)
        .expect("lookup renewed")
        .expect("open row");
    assert_eq!(current, outcome.current);
    assert_eq!(current.id, entity(2));
    assert_eq!(
        store.get_session(&entity(1)).expect("closed row"),
        Some(outcome.previous)
    );
    store.close_clean().expect("close clean");

    {
        let conn = Connection::open(&db).expect("direct open");
        conn.execute(
            "INSERT INTO sessions (id, kind, drone_id, session_dir, native_session_file, \
             stamp, prompt_hash, tools_hash, cwd, status, created_at, updated_at, closed_at) \
             VALUES (?1, 'mind', NULL, 'closed-only', 'file.jsonl', ?2, ?2, ?2, '/work', \
             'closed', 1, 2, 2)",
            params![entity(3), hash('a')],
        )
        .expect("insert closed row");
    }
    let reopened = Store::open(&db).expect("reopen store");
    assert_eq!(
        reopened
            .get_open_session_by_dir("closed-only")
            .expect("lookup closed-only"),
        None
    );
    assert_eq!(
        reopened
            .get_open_session_by_dir("lookup-directory")
            .expect("lookup current after reopen")
            .expect("open row"),
        outcome.current
    );
}

#[test]
fn duplicate_open_session_dir_is_refused_atomically() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let mut first_input = open_record(1);
    first_input.session_dir = "duplicate-directory".to_string();
    let first = store.open_session(first_input.clone()).expect("open first");

    let mut duplicate_input = open_record(2);
    duplicate_input.session_dir = first_input.session_dir.clone();
    let error = store
        .open_session(duplicate_input)
        .expect_err("duplicate open directory");
    assert!(
        matches!(error, StoreError::Conflict),
        "unexpected error: {error:?}"
    );
    assert_eq!(store.get_session(&entity(2)).expect("lookup new row"), None);
    assert_eq!(session_row_count(&db), 1);
    assert_eq!(event_row_count(&db), 0);
    assert_eq!(
        store
            .get_open_session_by_dir(&first_input.session_dir)
            .expect("lookup open")
            .expect("row"),
        first
    );
}

#[test]
fn renewal_persists_optional_resume_failure_only_when_present() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.open_session(open_record(1)).expect("open");

    let without = renew_record(1, 2, SessionRenewedReason::FileMissing);
    store
        .renew_session(without.clone())
        .expect("renew without failure");
    let failure = Some(SessionRenewedResumeFailure::ReportedFileMismatch);
    let mut with = renew_record(2, 3, SessionRenewedReason::FileCorrupt);
    with.resume_failure = failure;
    store
        .renew_session(with.clone())
        .expect("renew with failure");

    let expected_none = EventPayload::from_session_renewed(&SessionRenewedPayload {
        previous_session_id: without.previous_session_id.clone(),
        session_id: without.id.clone(),
        reason: without.reason,
        resume_failure: None,
    });
    let expected_some = EventPayload::from_session_renewed(&SessionRenewedPayload {
        previous_session_id: with.previous_session_id.clone(),
        session_id: with.id.clone(),
        reason: with.reason,
        resume_failure: failure,
    });

    let events = store.events(&query()).expect("events");
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].payload, expected_none);
    assert!(!events[0].payload.fields.contains_key("resumeFailure"));
    assert_eq!(events[1].payload, expected_some);
    assert_eq!(
        events[1].payload.fields.get("resumeFailure"),
        Some(&serde_json::Value::String(
            "reported_file_mismatch".to_string()
        ))
    );
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    let raw_rows: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT payload_json FROM events WHERE type = 'session_renewed' \
                 ORDER BY seq ASC",
            )
            .expect("prepare payload query");
        let rows = stmt.query_map([], |row| row.get(0)).expect("payload rows");
        rows.collect::<Result<_, _>>().expect("payload json")
    };
    assert_eq!(raw_rows.len(), 2);
    assert!(!raw_rows[0].contains("resumeFailure"));
    let decoded_none: SessionRenewedPayload =
        serde_json::from_str(&raw_rows[0]).expect("decode none payload");
    assert_eq!(decoded_none.resume_failure, None);
    let decoded_none_event: EventPayload =
        serde_json::from_str(&raw_rows[0]).expect("decode none event payload");
    assert_eq!(decoded_none_event, expected_none);
    assert!(raw_rows[1].contains("\"resumeFailure\":\"reported_file_mismatch\""));
    let decoded_some: SessionRenewedPayload =
        serde_json::from_str(&raw_rows[1]).expect("decode some payload");
    assert_eq!(decoded_some.resume_failure, failure);
    let decoded_some_event: EventPayload =
        serde_json::from_str(&raw_rows[1]).expect("decode some event payload");
    assert_eq!(decoded_some_event, expected_some);
}
