use rusqlite::{Connection, params};
use serde_json::json;
use tempfile::tempdir;
use tessik_contract::{
    ActorKind, CardActionAuthoring, CardAuthor, CardAuthoring, CardEffect,
    CardEffectOpenProviderSettings, CardEffectRetryTurn, CardRevisedPayload, CardStatus,
    CommandResult, CutoffKind, EVENT_CARD_CREATED, EVENT_CARD_REVISED, EVENT_CARD_WITHDRAWN,
    EVENT_PROVIDER_STATUS_CHANGED, EVENT_TURN_CUTOFF_DISMISSED, EVENT_TURN_CUTOFF_OPENED,
    EVENT_TURN_CUTOFF_RESOLVED, EventActor, EventPayload, EventRefs, ModelRole, Provider,
    ProviderStatus, ProviderVerification, Sequence, SessionKind, SessionSnapshot, TurnCutoff,
    TurnCutoffDismissedPayload, TurnCutoffOpenedPayload, TurnCutoffResolvedPayload,
    TurnCutoffStatus,
};
use tessik_core::{
    CardActionSource, CardAuthorScope, CardEffectHostFacts, CardIds, CardRevisionChange,
    OpenSessionRecord, new_session_id, new_turn_cutoff_id,
};
use tessik_store::{
    AnswerCardInput, AuthRejectionCardChange, AuthRejectionInput, EventsQuery, OpenTurnCutoffInput,
    ProviderKeyRecoveryInput, ProviderKeyStatusInput, ProviderKeyStatusOutcome,
    SUPPORTED_SCHEMA_VERSION, Store, StoreError,
};

const CREATED_AT_MS: i64 = 1_700_000_000_000;
const CREATED_AT_RFC3339: &str = "2023-11-14T22:13:20.000Z";
const RESOLVED_AT_MS: i64 = 1_700_000_000_500;
const RESOLVED_AT_RFC3339: &str = "2023-11-14T22:13:20.500Z";

fn hash(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn entity(n: u128) -> String {
    format!("018f0000-0000-7000-8000-{n:012x}")
}

fn events_query() -> EventsQuery {
    EventsQuery {
        limit: 100,
        ..EventsQuery::default()
    }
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
        created_at_ms: CREATED_AT_MS,
    };
    store.open_session(record.clone()).expect("open session");
    record
}

fn full_input(session_id: &str) -> OpenTurnCutoffInput {
    OpenTurnCutoffInput {
        session_id: session_id.to_string(),
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        kind: CutoffKind::RateLimited,
        stop_reason: "error".to_string(),
        error_status: Some(429),
        error_id: Some(524_288),
        retryable: Some(true),
        failed_message_id: Some("msg-user-failed".to_string()),
        card_id: Some(entity(104)),
        role: None,
        provider: None,
        created_at_ms: CREATED_AT_MS,
    }
}

const TURN_CUTOFF_COLUMNS: &[&str] = &[
    "id",
    "session_id",
    "project_id",
    "task_id",
    "drone_id",
    "kind",
    "stop_reason",
    "error_status",
    "error_id",
    "retryable",
    "failed_message_id",
    "card_id",
    "status",
    "created_at",
    "resolved_at",
    "role",
    "provider",
];

const INSERT_SQL: &str = "INSERT INTO turn_cutoffs (id, session_id, project_id, task_id, \
     drone_id, kind, stop_reason, error_status, error_id, retryable, failed_message_id, \
     card_id, status, created_at, resolved_at) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)";

fn insert_cutoff(
    conn: &Connection,
    id: &str,
    session_id: &str,
    kind: &str,
    status: &str,
    created_at: i64,
    resolved_at: Option<i64>,
) -> Result<usize, rusqlite::Error> {
    conn.execute(
        INSERT_SQL,
        params![
            id,
            session_id,
            Option::<String>::None,
            Option::<String>::None,
            Option::<String>::None,
            kind,
            "error",
            Option::<i64>::None,
            Option::<i64>::None,
            Option::<i64>::None,
            Option::<String>::None,
            Option::<String>::None,
            status,
            created_at,
            resolved_at,
        ],
    )
}

#[test]
fn migration_creates_turn_cutoffs_table_checks_indexes_and_context_columns() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.close_clean().expect("close clean");

    assert_eq!(SUPPORTED_SCHEMA_VERSION, 12);

    let conn = Connection::open(&db).expect("direct open");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));

    let mut stmt = conn
        .prepare("PRAGMA table_info(turn_cutoffs)")
        .expect("table info");
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get(1))
        .expect("columns")
        .collect::<Result<_, _>>()
        .expect("column names");
    assert_eq!(columns, TURN_CUTOFF_COLUMNS);

    // Context columns are nullable store-only fields. The role CHECK spans
    // the full model-role vocabulary; the provider CHECK covers chat
    // providers only because local_jev is the non-chat Sub-Mind endpoint and
    // must never appear in the Record or its persisted schema text (ADR 0005).
    let mut context_stmt = conn
        .prepare("PRAGMA table_info(turn_cutoffs)")
        .expect("context table info");
    let context_notnull: Vec<i64> = context_stmt
        .query_map([], |row| row.get(3))
        .expect("context notnull rows")
        .collect::<Result<_, _>>()
        .expect("context notnull values");
    assert_eq!(context_notnull.len(), TURN_CUTOFF_COLUMNS.len());
    for (name, notnull) in TURN_CUTOFF_COLUMNS.iter().zip(&context_notnull) {
        if *name == "role" || *name == "provider" {
            assert_eq!(*notnull, 0, "column {name} must be nullable");
        }
    }
    let insert_with_context = |id: &str, role: Option<&str>, provider: Option<&str>| {
        conn.execute(
            "INSERT INTO turn_cutoffs (id, session_id, kind, stop_reason, status, created_at, \
             role, provider) \
             VALUES (?1, ?2, 'unknown', 'error', 'open', 100, ?3, ?4)",
            params![id, format!("ctx-{id}"), role, provider],
        )
    };
    assert!(insert_with_context("ctx-plain", None, None).is_ok());
    assert!(insert_with_context("ctx-chat", Some("drone"), Some("deepseek")).is_ok());
    assert!(insert_with_context("ctx-review", Some("special_circumstances"), Some("zai")).is_ok());
    assert!(insert_with_context("ctx-sub-mind", Some("sub_mind"), None).is_ok());
    assert!(insert_with_context("ctx-bad-role", Some("bogus"), None).is_err());
    assert!(insert_with_context("ctx-bad-provider", None, Some("openai")).is_err());
    assert!(insert_with_context("ctx-jev-provider", None, Some("local_jev")).is_err());
    assert!(insert_with_context("ctx-empty-role", Some(""), None).is_err());
    assert!(insert_with_context("ctx-empty-provider", None, Some("")).is_err());

    // The persisted schema text must not reference local_jev anywhere; the
    // hub key-absence sweep rejects any occurrence inside hub.db bytes.
    let mut schema_stmt = conn
        .prepare("SELECT sql FROM sqlite_master WHERE sql IS NOT NULL")
        .expect("schema query");
    let schema_text: Vec<String> = schema_stmt
        .query_map([], |row| row.get(0))
        .expect("schema rows")
        .collect::<Result<_, _>>()
        .expect("schema text");
    for sql in &schema_text {
        assert!(!sql.contains("local_jev"), "schema leaked local_jev: {sql}");
    }

    for index in [
        "idx_turn_cutoffs_one_open_per_session",
        "idx_turn_cutoffs_session_created",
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

    // The Session uniqueness index is partial and unique over open rows.
    let index_sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'index' \
             AND name = 'idx_turn_cutoffs_one_open_per_session'",
            [],
            |row| row.get(0),
        )
        .expect("partial index sql");
    assert!(index_sql.contains("UNIQUE"), "index sql: {index_sql}");
    assert!(
        index_sql.contains("WHERE status = 'open'"),
        "index sql: {index_sql}"
    );

    // turn_cutoffs references other ledgers by plain ids, matching events.
    let fk_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_foreign_key_list('turn_cutoffs')",
            [],
            |row| row.get(0),
        )
        .expect("foreign keys");
    assert_eq!(fk_count, 0);

    // Valid open row inserts.
    assert!(insert_cutoff(&conn, "c1", "s1", "rate_limited", "open", 100, None).is_ok());
    // Duplicate open row for the same Session is refused.
    assert!(
        insert_cutoff(&conn, "c2", "s1", "rate_limited", "open", 101, None).is_err(),
        "second open cutoff for the same Session must be refused"
    );
    // Another Session can have an open row.
    assert!(insert_cutoff(&conn, "c3", "s2", "unknown", "open", 102, None).is_ok());
    // Closed rows can coexist with an open row for the same Session.
    assert!(
        insert_cutoff(
            &conn,
            "c4",
            "s1",
            "rate_limited",
            "resolved",
            100,
            Some(110)
        )
        .is_ok()
    );
    assert!(
        insert_cutoff(
            &conn,
            "c5",
            "s1",
            "rate_limited",
            "dismissed",
            100,
            Some(100)
        )
        .is_ok()
    );

    // Invalid kind, status, retryable representation, ranges, and empty ids.
    assert!(insert_cutoff(&conn, "bad-kind", "s3", "bogus", "open", 100, None).is_err());
    assert!(insert_cutoff(&conn, "bad-status", "s3", "unknown", "paused", 100, None).is_err());
    assert!(insert_cutoff(&conn, "empty-session", "", "unknown", "open", 100, None).is_err());
    assert!(insert_cutoff(&conn, "empty-id", "", "unknown", "open", 100, None).is_err());

    let bad_optional = [
        (
            "bad-error-status-negative",
            Some(-1i64),
            None,
            None,
            None,
            None,
        ),
        (
            "bad-error-status-high",
            Some(65_536),
            None,
            None,
            None,
            None,
        ),
        ("bad-error-id-negative", None, Some(-1i64), None, None, None),
        (
            "bad-error-id-high",
            None,
            Some(9_007_199_254_740_992i64),
            None,
            None,
            None,
        ),
        ("bad-retryable", None, None, Some(2i64), None, None),
        ("empty-project", None, None, None, Some(""), None),
        ("empty-task", None, None, None, None, Some("")),
    ];
    for (id, error_status, error_id, retryable, project_id, task_id) in bad_optional {
        let result = conn.execute(
            INSERT_SQL,
            params![
                id,
                "s3",
                project_id,
                task_id,
                Option::<String>::None,
                "unknown",
                "error",
                error_status,
                error_id,
                retryable,
                Option::<String>::None,
                Option::<String>::None,
                "open",
                100i64,
                Option::<i64>::None,
            ],
        );
        assert!(result.is_err(), "bad field case {id} must be refused");
    }
    let result = conn.execute(
        INSERT_SQL,
        params![
            "empty-failed-message",
            "s3",
            Option::<String>::None,
            Option::<String>::None,
            Option::<String>::None,
            "unknown",
            "error",
            Option::<i64>::None,
            Option::<i64>::None,
            Option::<i64>::None,
            "",
            Option::<String>::None,
            "open",
            100i64,
            Option::<i64>::None,
        ],
    );
    assert!(result.is_err());
    let result = conn.execute(
        INSERT_SQL,
        params![
            "empty-card",
            "s3",
            Option::<String>::None,
            Option::<String>::None,
            Option::<String>::None,
            "unknown",
            "error",
            Option::<i64>::None,
            Option::<i64>::None,
            Option::<i64>::None,
            Option::<String>::None,
            "",
            "open",
            100i64,
            Option::<i64>::None,
        ],
    );
    assert!(result.is_err());

    // Lifecycle timestamp consistency.
    assert!(
        insert_cutoff(
            &conn,
            "resolved-null",
            "s4",
            "unknown",
            "resolved",
            100,
            None
        )
        .is_err()
    );
    assert!(
        insert_cutoff(
            &conn,
            "dismissed-null",
            "s4",
            "unknown",
            "dismissed",
            100,
            None
        )
        .is_err()
    );
    assert!(
        insert_cutoff(
            &conn,
            "open-with-resolved",
            "s4",
            "unknown",
            "open",
            100,
            Some(100)
        )
        .is_err()
    );
    assert!(
        insert_cutoff(
            &conn,
            "resolved-early",
            "s4",
            "unknown",
            "resolved",
            100,
            Some(99)
        )
        .is_err()
    );
    assert!(insert_cutoff(&conn, "negative-created", "s4", "unknown", "open", -1, None).is_err());

    // Valid closed transitions pass.
    assert!(
        insert_cutoff(
            &conn,
            "resolved-ok",
            "s5",
            "unknown",
            "resolved",
            100,
            Some(100)
        )
        .is_ok()
    );
    assert!(
        insert_cutoff(
            &conn,
            "dismissed-ok",
            "s6",
            "unknown",
            "dismissed",
            100,
            Some(200)
        )
        .is_ok()
    );
}

fn insert_existing_session(conn: &Connection, id: &str, session_dir: &str) {
    conn.execute(
        "INSERT INTO sessions (id, kind, drone_id, session_dir, native_session_file, stamp, \
         prompt_hash, tools_hash, cwd, status, created_at, updated_at, closed_at) \
         VALUES (?1, 'drone', NULL, ?2, 'native.jsonl', ?3, ?3, ?3, '/work', 'open', ?4, ?4, NULL)",
        params![id, session_dir, hash('a'), CREATED_AT_MS],
    )
    .expect("insert session");
}

#[test]
fn upgrades_version_7_database_preserving_sessions() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    {
        let conn = Connection::open(&db).expect("direct open");
        for migration in [
            include_str!("../migrations/0001_baseline.sql"),
            include_str!("../migrations/0002_cards.sql"),
            include_str!("../migrations/0003_cards_resolution.sql"),
            include_str!("../migrations/0004_card_freeze.sql"),
            include_str!("../migrations/0005_card_evidence.sql"),
            include_str!("../migrations/0006_card_threads_read_state.sql"),
            include_str!("../migrations/0007_sessions.sql"),
        ] {
            conn.execute_batch(migration).expect("apply migration");
        }
        conn.execute_batch("PRAGMA user_version = 7;")
            .expect("set version");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('record_id', 'test-record')",
            [],
        )
        .expect("meta");
        insert_existing_session(&conn, "s-existing", "existing-dir");
    }

    let store = Store::open(&db).expect("open upgrades database");
    let session = store
        .get_session("s-existing")
        .expect("get session")
        .expect("existing session preserved");
    assert_eq!(session.session_dir, "existing-dir");
    assert_eq!(session.created_at_ms, CREATED_AT_MS);
    let snapshot = store.snapshot().expect("snapshot after upgrade");
    assert_eq!(
        snapshot.sessions,
        vec![SessionSnapshot {
            id: "s-existing".to_string(),
            kind: SessionKind::Drone,
            paused: false,
            open_cutoff: None,
        }]
    );
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));
    assert!(
        insert_cutoff(
            &conn,
            "after-upgrade",
            "s-existing",
            "unknown",
            "open",
            100,
            None
        )
        .is_ok()
    );
}

#[test]
fn open_turn_cutoff_commits_row_and_activity_visible_event_atomically() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "cutoff-session");

    let input = full_input(&session_id);
    let outcome = store.open_turn_cutoff(input.clone()).expect("open cutoff");

    let expected_error_id = Sequence::try_from(524_288u64).expect("error id fits U53");
    let expected_cutoff = TurnCutoff {
        id: outcome.cutoff.id.clone(),
        session_id: session_id.clone(),
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        kind: CutoffKind::RateLimited,
        stop_reason: "error".to_string(),
        error_status: Some(429),
        error_id: Some(expected_error_id),
        retryable: Some(true),
        failed_message_id: Some("msg-user-failed".to_string()),
        card_id: Some(entity(104)),
        status: TurnCutoffStatus::Open,
        created_at: CREATED_AT_RFC3339.to_string(),
        resolved_at: None,
    };
    assert_eq!(outcome.cutoff, expected_cutoff);
    let parsed = uuid::Uuid::parse_str(&outcome.cutoff.id).expect("cutoff id is a UUID");
    assert_eq!(parsed.get_version_num(), 7);
    assert_eq!(outcome.cutoff.id, outcome.cutoff.id.to_ascii_lowercase());

    let expected_refs = EventRefs {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        card_id: Some(entity(104)),
        session_id: Some(session_id.clone()),
        repo_id: None,
    };
    let expected_payload = EventPayload::from_turn_cutoff_opened(&TurnCutoffOpenedPayload {
        cutoff_id: outcome.cutoff.id.clone(),
        session_id: session_id.clone(),
        kind: CutoffKind::RateLimited,
        status: TurnCutoffStatus::Open,
        stop_reason: "error".to_string(),
        error_status: Some(429),
        error_id: Some(expected_error_id),
        retryable: Some(true),
        failed_message_id: Some("msg-user-failed".to_string()),
        card_id: Some(entity(104)),
    });
    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    assert_eq!(event.seq, 1);
    assert_eq!(event.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, CREATED_AT_MS);
    assert_eq!(event.refs, expected_refs);
    assert_eq!(event.payload, expected_payload);
    assert!(tessik_core::is_activity_visible_event(&event.event_type));
    assert_eq!(
        store.events(&events_query()).expect("events"),
        outcome.committed_events
    );
    assert_eq!(store.snapshot().expect("snapshot").seq, 1);

    store.close_clean().expect("close clean");
    let conn = Connection::open(&db).expect("direct open");
    type CutoffRow = (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<String>,
        Option<String>,
        String,
        i64,
        Option<i64>,
    );
    let row: CutoffRow = conn
        .query_row(
            "SELECT id, session_id, kind, project_id, task_id, drone_id, stop_reason, \
             error_status, error_id, retryable, failed_message_id, card_id, status, created_at, \
             resolved_at FROM turn_cutoffs WHERE id = ?1",
            params![outcome.cutoff.id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                    row.get(11)?,
                    row.get(12)?,
                    row.get(13)?,
                    row.get(14)?,
                ))
            },
        )
        .expect("cutoff row");
    assert_eq!(row.0, outcome.cutoff.id);
    assert_eq!(row.1, session_id);
    assert_eq!(row.2, "rate_limited");
    assert_eq!(row.3, Some(entity(101)));
    assert_eq!(row.4, Some(entity(102)));
    assert_eq!(row.5, Some(entity(103)));
    assert_eq!(row.6, "error");
    assert_eq!(row.7, Some(429));
    assert_eq!(row.8, Some(524_288));
    assert_eq!(row.9, Some(1));
    assert_eq!(row.10, Some("msg-user-failed".to_string()));
    assert_eq!(row.11, Some(entity(104)));
    assert_eq!(row.12, "open");
    assert_eq!(row.13, CREATED_AT_MS);
    assert_eq!(row.14, None);
}

#[test]
fn duplicate_open_cutoff_for_same_session_is_refused_without_side_effects() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_a = new_session_id();
    let session_b = new_session_id();
    open_session(&store, &session_a, "session-a");
    open_session(&store, &session_b, "session-b");

    store
        .open_turn_cutoff(full_input(&session_a))
        .expect("first cutoff for session a");

    let mut duplicate = full_input(&session_a);
    duplicate.kind = CutoffKind::Unknown;
    let error = store
        .open_turn_cutoff(duplicate)
        .expect_err("duplicate open cutoff");
    assert!(
        matches!(error, StoreError::Conflict),
        "unexpected error: {error:?}"
    );

    let events = store.events(&events_query()).expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(
        events[0].refs.session_id.as_deref(),
        Some(session_a.as_str())
    );

    // Another Session can open a cutoff independently.
    let second = store
        .open_turn_cutoff(full_input(&session_b))
        .expect("cutoff for session b");
    assert_eq!(second.cutoff.session_id, session_b);
    assert_eq!(second.cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(second.committed_events.len(), 1);
    assert_eq!(second.committed_events[0].seq, 2);

    let events = store.events(&events_query()).expect("events");
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[1].refs.session_id.as_deref(),
        Some(session_b.as_str())
    );
    assert_eq!(store.snapshot().expect("snapshot").seq, 2);

    store.close_clean().expect("close clean");
    let conn = Connection::open(&db).expect("direct open");
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM turn_cutoffs", [], |row| row.get(0))
        .expect("row count");
    assert_eq!(rows, 2);
    let open_rows: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT session_id FROM turn_cutoffs WHERE status = 'open' ORDER BY session_id",
            )
            .expect("prepare");
        let rows = stmt.query_map([], |row| row.get(0)).expect("query");
        rows.collect::<Result<_, _>>().expect("collect")
    };
    let mut expected = vec![session_a, session_b];
    expected.sort();
    assert_eq!(open_rows, expected);
}

fn open_drone_session(store: &Store, id: &str, session_dir: &str) -> OpenSessionRecord {
    let record = OpenSessionRecord {
        id: id.to_string(),
        kind: SessionKind::Drone,
        drone_id: Some(entity(900)),
        session_dir: session_dir.to_string(),
        native_session_file: format!("native-{id}.jsonl"),
        stamp: hash('d'),
        prompt_hash: hash('e'),
        tools_hash: hash('f'),
        cwd: "/work/drone".to_string(),
        created_at_ms: CREATED_AT_MS,
    };
    store
        .open_session(record.clone())
        .expect("open drone session");
    record
}

#[test]
fn open_cutoff_pauses_only_affected_session_and_snapshot_projects_it() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_a = new_session_id();
    let session_b = new_session_id();
    open_session(&store, &session_a, "session-a");
    open_drone_session(&store, &session_b, "session-b");
    let original_a = store
        .get_session(&session_a)
        .expect("get session a")
        .expect("session a row");
    let original_b = store
        .get_session(&session_b)
        .expect("get session b")
        .expect("session b row");

    assert_eq!(
        store.get_open_turn_cutoff(&session_a).expect("open lookup"),
        None
    );
    assert!(!store.session_is_paused(&session_a).expect("paused a"));
    assert!(!store.session_is_paused(&session_b).expect("paused b"));
    let initial = store.snapshot().expect("snapshot");
    assert_eq!(initial.sessions.len(), 2);
    assert!(initial.sessions.iter().all(|session| !session.paused));
    assert!(
        initial
            .sessions
            .iter()
            .all(|session| session.open_cutoff.is_none())
    );

    let outcome = store
        .open_turn_cutoff(full_input(&session_a))
        .expect("open cutoff");

    assert_eq!(
        store
            .get_open_turn_cutoff(&session_a)
            .expect("open lookup a"),
        Some(outcome.cutoff.clone())
    );
    assert_eq!(
        store
            .get_open_turn_cutoff(&session_b)
            .expect("open lookup b"),
        None
    );
    assert_eq!(
        store
            .get_turn_cutoff(&outcome.cutoff.id)
            .expect("get cutoff"),
        Some(outcome.cutoff.clone())
    );
    assert_eq!(
        store.get_turn_cutoff(&entity(404)).expect("missing cutoff"),
        None
    );
    assert!(store.session_is_paused(&session_a).expect("paused a"));
    assert!(!store.session_is_paused(&session_b).expect("paused b"));

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.sessions.len(), 2);
    let snapshot_a = snapshot
        .sessions
        .iter()
        .find(|session| session.id == session_a)
        .expect("snapshot session a");
    assert_eq!(
        snapshot_a,
        &SessionSnapshot {
            id: session_a.clone(),
            kind: SessionKind::Mind,
            paused: true,
            open_cutoff: Some(outcome.cutoff.clone()),
        }
    );
    let snapshot_b = snapshot
        .sessions
        .iter()
        .find(|session| session.id == session_b)
        .expect("snapshot session b");
    assert_eq!(
        snapshot_b,
        &SessionSnapshot {
            id: session_b.clone(),
            kind: SessionKind::Drone,
            paused: false,
            open_cutoff: None,
        }
    );

    // Session ledger rows are untouched by cutoff state.
    assert_eq!(
        store
            .get_session(&session_a)
            .expect("get a")
            .expect("row a"),
        original_a
    );
    assert_eq!(
        store
            .get_session(&session_b)
            .expect("get b")
            .expect("row b"),
        original_b
    );
    assert_eq!(original_a.updated_at_ms, CREATED_AT_MS);
    assert_eq!(original_b.updated_at_ms, CREATED_AT_MS);

    store.close_clean().expect("close clean");
    let conn = Connection::open(&db).expect("direct open");
    let statuses: Vec<(String, String, Option<i64>)> = {
        let mut stmt = conn
            .prepare("SELECT id, status, closed_at FROM sessions ORDER BY id")
            .expect("prepare");
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .expect("query");
        rows.collect::<Result<_, _>>().expect("collect")
    };
    assert_eq!(statuses.len(), 2);
    assert!(
        statuses
            .iter()
            .all(|(_, status, closed_at)| status == "open" && closed_at.is_none())
    );
}

#[test]
fn get_open_turn_cutoff_and_corrupt_rows_validation_edges() {
    let dir = tempdir().expect("tempdir");
    let store = Store::open(&dir.path().join("hub.db")).expect("open store");
    for invalid in ["", "bad\nid"] {
        assert!(matches!(
            store.get_open_turn_cutoff(invalid),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(matches!(
            store.get_turn_cutoff(invalid),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(matches!(
            store.session_is_paused(invalid),
            Err(StoreError::InvalidInput(_))
        ));
    }
    assert!(store.snapshot().expect("snapshot").sessions.is_empty());
    store.close_clean().expect("close clean");
}

#[test]
fn resolve_turn_cutoff_transitions_open_row_and_emits_resolved_event() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_a = new_session_id();
    let session_b = new_session_id();
    open_session(&store, &session_a, "resolve-a");
    open_session(&store, &session_b, "resolve-b");
    let opened = store
        .open_turn_cutoff(full_input(&session_a))
        .expect("open cutoff a");
    let opened_b = store
        .open_turn_cutoff(full_input(&session_b))
        .expect("open cutoff b");

    let cutoff_id = opened.cutoff.id.clone();
    // Invalid timestamp and missing id are refused without writing an event.
    assert!(matches!(
        store.resolve_turn_cutoff(&cutoff_id, CREATED_AT_MS - 1),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.resolve_turn_cutoff(&cutoff_id, -1),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        store.resolve_turn_cutoff(&entity(404), RESOLVED_AT_MS),
        Err(StoreError::NotFound)
    ));
    assert!(matches!(
        store.resolve_turn_cutoff("", RESOLVED_AT_MS),
        Err(StoreError::InvalidInput(_))
    ));
    assert_eq!(store.events(&events_query()).expect("events").len(), 2);
    assert_eq!(
        store
            .get_turn_cutoff(&cutoff_id)
            .expect("still open")
            .expect("row"),
        opened.cutoff
    );

    let resolved = store
        .resolve_turn_cutoff(&cutoff_id, RESOLVED_AT_MS)
        .expect("resolve cutoff");
    let expected_cutoff = TurnCutoff {
        status: TurnCutoffStatus::Resolved,
        resolved_at: Some(RESOLVED_AT_RFC3339.to_string()),
        ..opened.cutoff.clone()
    };
    assert_eq!(resolved.cutoff, expected_cutoff);
    let expected_refs = EventRefs {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        card_id: Some(entity(104)),
        session_id: Some(session_a.clone()),
        repo_id: None,
    };
    let expected_payload = EventPayload::from_turn_cutoff_resolved(&TurnCutoffResolvedPayload {
        cutoff_id: cutoff_id.clone(),
        session_id: session_a.clone(),
        kind: CutoffKind::RateLimited,
        status: TurnCutoffStatus::Resolved,
    });
    assert_eq!(resolved.committed_events.len(), 1);
    let event = &resolved.committed_events[0];
    assert_eq!(event.seq, 3);
    assert_eq!(event.event_type, EVENT_TURN_CUTOFF_RESOLVED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, RESOLVED_AT_MS);
    assert_eq!(event.refs, expected_refs);
    assert_eq!(event.payload, expected_payload);
    assert!(tessik_core::is_activity_visible_event(&event.event_type));
    assert_eq!(
        store.events(&events_query()).expect("events"),
        [
            opened.committed_events[0].clone(),
            opened_b.committed_events[0].clone(),
            event.clone()
        ]
    );

    assert_eq!(
        store.get_turn_cutoff(&cutoff_id).expect("get resolved"),
        Some(expected_cutoff.clone())
    );
    assert_eq!(
        store
            .get_open_turn_cutoff(&session_a)
            .expect("open lookup a"),
        None
    );
    assert!(!store.session_is_paused(&session_a).expect("paused a"));
    assert!(store.session_is_paused(&session_b).expect("paused b"));
    assert_eq!(
        store
            .get_open_turn_cutoff(&session_b)
            .expect("open lookup b"),
        Some(opened_b.cutoff.clone())
    );

    let snapshot = store.snapshot().expect("snapshot");
    let snapshot_a = snapshot
        .sessions
        .iter()
        .find(|session| session.id == session_a)
        .expect("snapshot a");
    assert!(!snapshot_a.paused);
    assert!(snapshot_a.open_cutoff.is_none());
    let snapshot_b = snapshot
        .sessions
        .iter()
        .find(|session| session.id == session_b)
        .expect("snapshot b");
    assert!(snapshot_b.paused);
    assert_eq!(snapshot_b.open_cutoff, Some(opened_b.cutoff.clone()));

    // Repeated resolve and a dismiss attempt on a resolved row are refused.
    let repeated = store
        .resolve_turn_cutoff(&cutoff_id, RESOLVED_AT_MS + 1)
        .expect_err("repeat resolve");
    assert!(matches!(repeated, StoreError::Conflict));
    let dismissed_after = store
        .dismiss_turn_cutoff(&cutoff_id, RESOLVED_AT_MS + 1)
        .expect_err("dismiss resolved");
    assert!(matches!(dismissed_after, StoreError::Conflict));
    assert_eq!(store.events(&events_query()).expect("events").len(), 3);
    assert_eq!(
        store
            .get_turn_cutoff(&cutoff_id)
            .expect("state unchanged")
            .expect("row"),
        expected_cutoff
    );

    store.close_clean().expect("close clean");
    let conn = Connection::open(&db).expect("direct open");
    let (status, resolved_at): (String, Option<i64>) = conn
        .query_row(
            "SELECT status, resolved_at FROM turn_cutoffs WHERE id = ?1",
            params![cutoff_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("row state");
    assert_eq!(status, "resolved");
    assert_eq!(resolved_at, Some(RESOLVED_AT_MS));
}

#[test]
fn dismiss_turn_cutoff_transitions_open_row_and_emits_dismissed_event() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_a = new_session_id();
    let session_b = new_session_id();
    open_session(&store, &session_a, "dismiss-a");
    open_session(&store, &session_b, "dismiss-b");
    let opened = store
        .open_turn_cutoff(full_input(&session_a))
        .expect("open cutoff a");
    let opened_b = store
        .open_turn_cutoff(full_input(&session_b))
        .expect("open cutoff b");

    let dismissed = store
        .dismiss_turn_cutoff(&opened.cutoff.id, RESOLVED_AT_MS)
        .expect("dismiss cutoff");
    let expected_cutoff = TurnCutoff {
        status: TurnCutoffStatus::Dismissed,
        resolved_at: Some(RESOLVED_AT_RFC3339.to_string()),
        ..opened.cutoff.clone()
    };
    assert_eq!(dismissed.cutoff, expected_cutoff);
    let expected_refs = EventRefs {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        card_id: Some(entity(104)),
        session_id: Some(session_a.clone()),
        repo_id: None,
    };
    let expected_payload = EventPayload::from_turn_cutoff_dismissed(&TurnCutoffDismissedPayload {
        cutoff_id: opened.cutoff.id.clone(),
        session_id: session_a.clone(),
        kind: CutoffKind::RateLimited,
        status: TurnCutoffStatus::Dismissed,
    });
    assert_eq!(dismissed.committed_events.len(), 1);
    let event = &dismissed.committed_events[0];
    assert_eq!(event.seq, 3);
    assert_eq!(event.event_type, EVENT_TURN_CUTOFF_DISMISSED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, RESOLVED_AT_MS);
    assert_eq!(event.refs, expected_refs);
    assert_eq!(event.payload, expected_payload);
    assert!(tessik_core::is_activity_visible_event(&event.event_type));
    assert_eq!(
        store
            .get_turn_cutoff(&opened.cutoff.id)
            .expect("get dismissed"),
        Some(expected_cutoff)
    );
    assert_eq!(
        store
            .get_open_turn_cutoff(&session_a)
            .expect("open lookup a"),
        None
    );
    assert!(!store.session_is_paused(&session_a).expect("paused a"));
    assert!(store.session_is_paused(&session_b).expect("paused b"));
    assert_eq!(
        store
            .get_open_turn_cutoff(&session_b)
            .expect("open lookup b"),
        Some(opened_b.cutoff.clone())
    );

    let repeated = store
        .dismiss_turn_cutoff(&opened.cutoff.id, RESOLVED_AT_MS + 1)
        .expect_err("repeat dismiss");
    assert!(matches!(repeated, StoreError::Conflict));
    let resolve_after = store
        .resolve_turn_cutoff(&opened.cutoff.id, RESOLVED_AT_MS + 1)
        .expect_err("resolve dismissed");
    assert!(matches!(resolve_after, StoreError::Conflict));
    assert_eq!(store.events(&events_query()).expect("events").len(), 3);

    // Equal resolved and created timestamps are allowed by the schema.
    let equal = store
        .dismiss_turn_cutoff(&opened_b.cutoff.id, CREATED_AT_MS)
        .expect("dismiss at created time");
    assert_eq!(
        equal.cutoff.resolved_at.as_deref(),
        Some(CREATED_AT_RFC3339)
    );
    assert_eq!(equal.cutoff.status, TurnCutoffStatus::Dismissed);
}

#[test]
fn forced_event_failure_rolls_back_cutoff_open_and_transitions() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "rollback-session");

    let admin = Connection::open(&db).expect("admin connection");
    admin
        .execute_batch(
            "PRAGMA busy_timeout = 5000;
             CREATE TRIGGER fail_cutoff_opened_event
             BEFORE INSERT ON events
             WHEN NEW.type = 'turn_cutoff_opened'
             BEGIN
                 SELECT RAISE(ABORT, 'forced cutoff opened failure');
             END;",
        )
        .expect("install open failure trigger");

    let failed_open = store
        .open_turn_cutoff(full_input(&session_id))
        .expect_err("forced open failure");
    assert!(matches!(
        failed_open,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));
    assert_eq!(store.events(&events_query()).expect("events").len(), 0);
    let cutoff_rows: i64 = admin
        .query_row("SELECT COUNT(*) FROM turn_cutoffs", [], |row| row.get(0))
        .expect("cutoff count");
    assert_eq!(cutoff_rows, 0);
    assert!(!store.session_is_paused(&session_id).expect("not paused"));

    admin
        .execute_batch("DROP TRIGGER fail_cutoff_opened_event;")
        .expect("drop open trigger");
    let opened = store
        .open_turn_cutoff(full_input(&session_id))
        .expect("open after rollback");
    assert_eq!(opened.committed_events[0].seq, 1);
    assert!(store.session_is_paused(&session_id).expect("paused"));

    admin
        .execute_batch(
            "CREATE TRIGGER fail_cutoff_transition_event
             BEFORE INSERT ON events
             WHEN NEW.type IN ('turn_cutoff_resolved', 'turn_cutoff_dismissed')
             BEGIN
                 SELECT RAISE(ABORT, 'forced cutoff transition failure');
             END;",
        )
        .expect("install transition failure trigger");

    let failed_resolve = store
        .resolve_turn_cutoff(&opened.cutoff.id, RESOLVED_AT_MS)
        .expect_err("forced resolve failure");
    assert!(matches!(
        failed_resolve,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));
    assert_eq!(
        store
            .get_turn_cutoff(&opened.cutoff.id)
            .expect("get after resolve failure"),
        Some(opened.cutoff.clone())
    );
    assert_eq!(
        store
            .get_open_turn_cutoff(&session_id)
            .expect("open after resolve failure"),
        Some(opened.cutoff.clone())
    );
    assert!(store.session_is_paused(&session_id).expect("paused"));
    assert_eq!(store.events(&events_query()).expect("events").len(), 1);
    assert_eq!(store.snapshot().expect("snapshot").seq, 1);

    let failed_dismiss = store
        .dismiss_turn_cutoff(&opened.cutoff.id, RESOLVED_AT_MS)
        .expect_err("forced dismiss failure");
    assert!(matches!(
        failed_dismiss,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));
    assert_eq!(
        store
            .get_turn_cutoff(&opened.cutoff.id)
            .expect("get after dismiss failure"),
        Some(opened.cutoff.clone())
    );
    assert!(store.session_is_paused(&session_id).expect("paused"));
    assert_eq!(store.events(&events_query()).expect("events").len(), 1);

    admin
        .execute_batch("DROP TRIGGER fail_cutoff_transition_event;")
        .expect("drop transition trigger");
    let resolved = store
        .resolve_turn_cutoff(&opened.cutoff.id, RESOLVED_AT_MS)
        .expect("resolve after rollback");
    assert_eq!(resolved.cutoff.status, TurnCutoffStatus::Resolved);
    assert_eq!(store.events(&events_query()).expect("events").len(), 2);
    assert!(!store.session_is_paused(&session_id).expect("not paused"));
}

#[test]
fn open_turn_cutoff_validates_inputs_before_writing() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();

    let mut invalid_inputs = Vec::new();
    let mut input = full_input(&session_id);
    input.session_id.clear();
    invalid_inputs.push(("empty session", input));
    let mut input = full_input(&session_id);
    input.session_id = "bad\nsession".to_string();
    invalid_inputs.push(("control session", input));
    let mut input = full_input(&session_id);
    input.project_id = Some(String::new());
    invalid_inputs.push(("empty project", input));
    let mut input = full_input(&session_id);
    input.task_id = Some("bad\ttask".to_string());
    invalid_inputs.push(("control task", input));
    let mut input = full_input(&session_id);
    input.drone_id = Some(String::new());
    invalid_inputs.push(("empty drone", input));
    let mut input = full_input(&session_id);
    input.failed_message_id = Some(String::new());
    invalid_inputs.push(("empty failed message", input));
    let mut input = full_input(&session_id);
    input.failed_message_id = Some("bad\nmessage".to_string());
    invalid_inputs.push(("control failed message", input));
    let mut input = full_input(&session_id);
    input.card_id = Some(String::new());
    invalid_inputs.push(("empty card", input));
    let mut input = full_input(&session_id);
    input.created_at_ms = -1;
    invalid_inputs.push(("negative timestamp", input));
    let mut input = full_input(&session_id);
    input.error_id = Some(9_007_199_254_740_992);
    invalid_inputs.push(("error id above U53", input));

    for (label, input) in invalid_inputs {
        let error = store
            .open_turn_cutoff(input)
            .expect_err("invalid cutoff input");
        assert!(
            matches!(error, StoreError::InvalidInput(_)),
            "{label}: unexpected error {error:?}"
        );
    }
    assert_eq!(store.events(&events_query()).expect("events").len(), 0);
    assert_eq!(store.snapshot().expect("snapshot").seq, 0);
    let admin = Connection::open(&db).expect("admin connection");
    let rows: i64 = admin
        .query_row("SELECT COUNT(*) FROM turn_cutoffs", [], |row| row.get(0))
        .expect("cutoff count");
    assert_eq!(rows, 0);
}

#[test]
fn open_turn_cutoff_persists_boundary_values_and_minimal_optional_fields() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_full = new_session_id();
    let session_minimal = new_session_id();
    open_session(&store, &session_full, "full-fields");
    open_session(&store, &session_minimal, "minimal-fields");

    let max_u53 = 9_007_199_254_740_991u64;
    let mut full = full_input(&session_full);
    full.error_status = Some(65_535);
    full.error_id = Some(max_u53);
    full.retryable = Some(false);
    let full_outcome = store.open_turn_cutoff(full).expect("full cutoff");
    assert_eq!(full_outcome.cutoff.error_status, Some(65_535));
    assert_eq!(
        full_outcome.cutoff.error_id,
        Some(Sequence::try_from(max_u53).expect("max U53"))
    );
    assert_eq!(full_outcome.cutoff.retryable, Some(false));

    let minimal = OpenTurnCutoffInput {
        session_id: session_minimal.clone(),
        project_id: None,
        task_id: None,
        drone_id: None,
        kind: CutoffKind::Unknown,
        stop_reason: "error".to_string(),
        error_status: None,
        error_id: None,
        retryable: None,
        failed_message_id: None,
        card_id: None,
        role: None,
        provider: None,
        created_at_ms: CREATED_AT_MS,
    };
    let minimal_outcome = store.open_turn_cutoff(minimal).expect("minimal cutoff");
    let expected_minimal = TurnCutoff {
        id: minimal_outcome.cutoff.id.clone(),
        session_id: session_minimal.clone(),
        project_id: None,
        task_id: None,
        drone_id: None,
        kind: CutoffKind::Unknown,
        stop_reason: "error".to_string(),
        error_status: None,
        error_id: None,
        retryable: None,
        failed_message_id: None,
        card_id: None,
        status: TurnCutoffStatus::Open,
        created_at: CREATED_AT_RFC3339.to_string(),
        resolved_at: None,
    };
    assert_eq!(minimal_outcome.cutoff, expected_minimal);
    let expected_refs = EventRefs {
        project_id: None,
        task_id: None,
        drone_id: None,
        card_id: None,
        session_id: Some(session_minimal.clone()),
        repo_id: None,
    };
    assert_eq!(minimal_outcome.committed_events[0].refs, expected_refs);
    let expected_payload = EventPayload::from_turn_cutoff_opened(&TurnCutoffOpenedPayload {
        cutoff_id: minimal_outcome.cutoff.id.clone(),
        session_id: session_minimal.clone(),
        kind: CutoffKind::Unknown,
        status: TurnCutoffStatus::Open,
        stop_reason: "error".to_string(),
        error_status: None,
        error_id: None,
        retryable: None,
        failed_message_id: None,
        card_id: None,
    });
    assert_eq!(
        minimal_outcome.committed_events[0].payload,
        expected_payload
    );
    let keys: Vec<&str> = minimal_outcome.committed_events[0]
        .payload
        .fields
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        vec!["cutoffId", "kind", "sessionId", "status", "stopReason"]
    );

    store.close_clean().expect("close clean");
    let conn = Connection::open(&db).expect("direct open");
    let row: (Option<i64>, Option<i64>, Option<i64>, Option<i64>) = conn
        .query_row(
            "SELECT error_status, error_id, retryable, resolved_at \
             FROM turn_cutoffs WHERE id = ?1",
            params![full_outcome.cutoff.id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("full row");
    assert_eq!(
        row,
        (Some(65_535), Some(9_007_199_254_740_991), Some(0), None)
    );
    let minimal_blob: Option<String> = conn
        .query_row(
            "SELECT CASE WHEN project_id IS NULL AND task_id IS NULL AND drone_id IS NULL \
             AND error_status IS NULL AND error_id IS NULL AND retryable IS NULL \
             AND failed_message_id IS NULL AND card_id IS NULL THEN 'ok' END \
             FROM turn_cutoffs WHERE id = ?1",
            params![minimal_outcome.cutoff.id],
            |row| row.get(0),
        )
        .expect("minimal row nulls");
    assert_eq!(minimal_blob.as_deref(), Some("ok"));
}

#[test]
fn corrupt_turn_cutoff_rows_map_to_corrupt_error() {
    let cases = [
        (
            "kind",
            "UPDATE turn_cutoffs SET kind = 'bogus' WHERE id = ?1",
        ),
        (
            "error_status",
            "UPDATE turn_cutoffs SET error_status = 70000 WHERE id = ?1",
        ),
        (
            "error_id",
            "UPDATE turn_cutoffs SET error_id = 9007199254740992 WHERE id = ?1",
        ),
        (
            "retryable",
            "UPDATE turn_cutoffs SET retryable = 2 WHERE id = ?1",
        ),
        (
            "open_with_resolved_at",
            "UPDATE turn_cutoffs SET resolved_at = created_at WHERE id = ?1",
        ),
    ];
    for (label, update_sql) in cases {
        let dir = tempdir().expect("tempdir");
        let db = dir.path().join("hub.db");
        let store = Store::open(&db).expect("open store");
        let session_id = new_session_id();
        open_session(&store, &session_id, &format!("corrupt-{label}"));
        let opened = store
            .open_turn_cutoff(full_input(&session_id))
            .expect("open cutoff");
        store.close_clean().expect("close clean");
        {
            let conn = Connection::open(&db).expect("direct open");
            conn.execute_batch("PRAGMA ignore_check_constraints = ON;")
                .expect("ignore checks");
            conn.execute(update_sql, params![opened.cutoff.id])
                .expect("corrupt row");
        }
        let reopened = Store::open(&db).expect("reopen corrupt store");
        let by_id = reopened.get_turn_cutoff(&opened.cutoff.id);
        assert!(
            matches!(by_id, Err(StoreError::Corrupt)),
            "{label}: expected Corrupt from get_turn_cutoff, got {by_id:?}"
        );
        let open_lookup = reopened.get_open_turn_cutoff(&session_id);
        assert!(
            matches!(open_lookup, Err(StoreError::Corrupt)),
            "{label}: expected Corrupt from get_open_turn_cutoff, got {open_lookup:?}"
        );
        let paused = reopened.session_is_paused(&session_id);
        assert!(
            matches!(paused, Err(StoreError::Corrupt)),
            "{label}: expected Corrupt from session_is_paused, got {paused:?}"
        );
        let snapshot = reopened.snapshot();
        assert!(
            matches!(snapshot, Err(StoreError::Corrupt)),
            "{label}: expected Corrupt from snapshot, got {snapshot:?}"
        );
        reopened.close_clean().expect("close clean");
    }

    // A corrupt non-open status is invisible to open-row projections but a
    // point read still reports Corrupt.
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "corrupt-status");
    let opened = store
        .open_turn_cutoff(full_input(&session_id))
        .expect("open cutoff");
    store.close_clean().expect("close clean");
    {
        let conn = Connection::open(&db).expect("direct open");
        conn.execute_batch("PRAGMA ignore_check_constraints = ON;")
            .expect("ignore checks");
        conn.execute(
            "UPDATE turn_cutoffs SET status = 'bogus' WHERE id = ?1",
            params![opened.cutoff.id],
        )
        .expect("corrupt status");
    }
    let reopened = Store::open(&db).expect("reopen");
    assert!(matches!(
        reopened.get_turn_cutoff(&opened.cutoff.id),
        Err(StoreError::Corrupt)
    ));
    assert_eq!(
        reopened
            .get_open_turn_cutoff(&session_id)
            .expect("open lookup"),
        None
    );
    assert!(!reopened.session_is_paused(&session_id).expect("paused"));
    let snapshot = reopened.snapshot().expect("snapshot");
    assert!(!snapshot.sessions[0].paused);
    assert!(snapshot.sessions[0].open_cutoff.is_none());
    reopened.close_clean().expect("close clean");
}

#[test]
fn cutoff_lifecycle_never_mutates_session_or_transcript_files() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "transcript-session");
    let session_before = store
        .get_session(&session_id)
        .expect("get session")
        .expect("session row");

    let transcript_dir = dir.path().join("sessions").join(&session_id);
    std::fs::create_dir_all(&transcript_dir).expect("create transcript dir");
    let transcript_path = transcript_dir.join("transcript.jsonl");
    let transcript_body = "{\"role\":\"user\",\"body\":\"PRIVATE_FAILED_TURN_BODY\"}\n\
                           {\"role\":\"assistant\",\"body\":\"partial\"}\n";
    std::fs::write(&transcript_path, transcript_body).expect("write transcript");
    let bytes_before = std::fs::read(&transcript_path).expect("read transcript before");

    let opened = store
        .open_turn_cutoff(full_input(&session_id))
        .expect("open cutoff");
    assert_eq!(
        opened.cutoff.failed_message_id.as_deref(),
        Some("msg-user-failed")
    );
    let payloads: Vec<EventPayload> = store
        .events(&events_query())
        .expect("events")
        .into_iter()
        .map(|event| event.payload)
        .collect();
    let serialized = format!(
        "{}{}",
        serde_json::to_string(&opened.cutoff).expect("serialize cutoff"),
        serde_json::to_string(&payloads).expect("serialize payloads")
    );
    assert!(!serialized.contains("PRIVATE_FAILED_TURN_BODY"));
    assert_eq!(
        std::fs::read(&transcript_path).expect("read transcript after open"),
        bytes_before
    );

    store
        .resolve_turn_cutoff(&opened.cutoff.id, RESOLVED_AT_MS)
        .expect("resolve cutoff");
    let second = store
        .open_turn_cutoff(full_input(&session_id))
        .expect("reopen cutoff after resolve");
    store
        .dismiss_turn_cutoff(&second.cutoff.id, RESOLVED_AT_MS + 10)
        .expect("dismiss cutoff");

    assert_eq!(
        std::fs::read(&transcript_path).expect("read transcript after lifecycle"),
        bytes_before
    );
    assert!(transcript_path.exists());
    assert_eq!(
        store
            .get_session(&session_id)
            .expect("get session after")
            .expect("session row after"),
        session_before
    );
    let snapshot = store.snapshot().expect("snapshot");
    assert!(!snapshot.sessions[0].paused);
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct open");
    let transcript_tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
             AND lower(name) LIKE '%transcript%'",
            [],
            |row| row.get(0),
        )
        .expect("transcript table scan");
    assert_eq!(transcript_tables, 0);
    let stored_values: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT id || '|' || session_id || '|' || stop_reason || '|' || \
                 COALESCE(failed_message_id, '') FROM turn_cutoffs ORDER BY created_at, id",
            )
            .expect("prepare cutoff scan");
        let rows = stmt.query_map([], |row| row.get(0)).expect("query");
        rows.collect::<Result<_, _>>().expect("collect")
    };
    assert!(
        stored_values
            .iter()
            .all(|value| !value.contains("PRIVATE_FAILED_TURN_BODY"))
    );
    let payloads: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT payload_json FROM events WHERE type LIKE 'turn_cutoff_%' ORDER BY seq")
            .expect("prepare payload scan");
        let rows = stmt.query_map([], |row| row.get(0)).expect("query");
        rows.collect::<Result<_, _>>().expect("collect")
    };
    assert_eq!(payloads.len(), 4);
    assert!(
        payloads
            .iter()
            .all(|payload| !payload.contains("PRIVATE_FAILED_TURN_BODY"))
    );
}

fn recovery_authoring(session_id: &str, cutoff_id: &str) -> CardAuthoring {
    CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        session_id: Some(session_id.to_string()),
        title: "Try the turn again".to_string(),
        body: "The turn stopped before finishing.".to_string(),
        actions: vec![CardActionAuthoring {
            id: "action_retry".to_string(),
            label: "Try again".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: Some(CardEffect::RetryTurn(CardEffectRetryTurn {
                cutoff_id: cutoff_id.to_string(),
            })),
        }],
        evidence: None,
    }
}

#[test]
fn open_turn_cutoff_with_card_commits_card_cutoff_and_ordered_events_atomically() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "card-cutoff-session");

    let cutoff_id = new_turn_cutoff_id();
    let ids = CardIds {
        card_id: entity(901),
        revision_id: entity(902),
    };
    let mut input = full_input(&session_id);
    input.card_id = Some(ids.card_id.clone());
    let authoring = recovery_authoring(&session_id, &cutoff_id);
    let outcome = store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            input,
            &CardAuthorScope::Host,
            &authoring,
            ids.clone(),
        )
        .expect("open cutoff with card");

    assert_eq!(outcome.cutoff.id, cutoff_id);
    assert_eq!(
        outcome.cutoff.card_id.as_deref(),
        Some(ids.card_id.as_str())
    );
    assert_eq!(outcome.committed_events.len(), 2);
    let card_event = &outcome.committed_events[0];
    assert_eq!(card_event.event_type, EVENT_CARD_CREATED);
    assert_eq!(card_event.seq, 1);
    assert_eq!(
        card_event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(card_event.created_at_ms, CREATED_AT_MS);
    assert_eq!(
        card_event.refs.card_id.as_deref(),
        Some(ids.card_id.as_str())
    );
    assert_eq!(
        card_event.refs.session_id.as_deref(),
        Some(session_id.as_str())
    );
    let opened_event = &outcome.committed_events[1];
    assert_eq!(opened_event.event_type, EVENT_TURN_CUTOFF_OPENED);
    assert_eq!(opened_event.seq, 2);
    assert_eq!(opened_event.created_at_ms, CREATED_AT_MS);
    assert_eq!(
        opened_event.refs.card_id.as_deref(),
        Some(ids.card_id.as_str())
    );
    assert_eq!(
        opened_event.payload.fields.get("cardId"),
        Some(&json!(ids.card_id))
    );
    assert_eq!(
        opened_event.payload.fields.get("cutoffId"),
        Some(&json!(cutoff_id))
    );

    let card = store
        .card_by_id(&ids.card_id)
        .expect("card lookup")
        .expect("emitted card");
    assert_eq!(card.author, CardAuthor::Host);
    assert_eq!(card.created_at_ms, CREATED_AT_MS);
    assert_eq!(card.title, "Try the turn again");
    let revision = store
        .card_revision(&ids.card_id, &ids.revision_id)
        .expect("revision lookup")
        .expect("emitted revision");
    assert_eq!(revision.body, "The turn stopped before finishing.");
    assert_eq!(
        store.events(&events_query()).expect("events"),
        outcome.committed_events
    );
    assert!(store.session_is_paused(&session_id).expect("paused"));
    assert_eq!(store.snapshot().expect("snapshot").cards.len(), 1);
}

#[test]
fn open_turn_cutoff_with_card_duplicate_open_rolls_back_card_and_events() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "duplicate-card-session");

    let first = store
        .open_turn_cutoff(full_input(&session_id))
        .expect("first cutoff");
    let cutoff_id = new_turn_cutoff_id();
    let ids = CardIds {
        card_id: entity(911),
        revision_id: entity(912),
    };
    let mut input = full_input(&session_id);
    input.card_id = Some(ids.card_id.clone());
    let authoring = recovery_authoring(&session_id, &cutoff_id);
    let error = store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            input,
            &CardAuthorScope::Host,
            &authoring,
            ids.clone(),
        )
        .expect_err("duplicate open must be refused");
    assert!(
        matches!(error, StoreError::Conflict),
        "unexpected errors: {error:?}"
    );

    assert_eq!(store.card_by_id(&ids.card_id).expect("card lookup"), None);
    assert_eq!(
        store
            .card_revision(&ids.card_id, &ids.revision_id)
            .expect("revision lookup"),
        None
    );
    assert_eq!(
        store.events(&events_query()).expect("events"),
        first.committed_events
    );
    assert_eq!(store.snapshot().expect("snapshot").seq, 1);
    assert!(store.snapshot().expect("snapshot").cards.is_empty());
    assert_eq!(store.get_turn_cutoff(&cutoff_id).expect("lookup"), None);
    assert_eq!(
        store
            .get_open_turn_cutoff(&session_id)
            .expect("open lookup"),
        Some(first.cutoff)
    );
}

#[test]
fn attach_card_to_open_turn_cutoff_links_card_emits_event_and_refuses_duplicates() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "attach-card-session");

    let mut input = full_input(&session_id);
    input.card_id = None;
    let opened = store.open_turn_cutoff(input).expect("open cutoff");
    assert_eq!(opened.cutoff.card_id, None);

    let ids = CardIds {
        card_id: entity(921),
        revision_id: entity(922),
    };
    let authoring = recovery_authoring(&session_id, &opened.cutoff.id);
    let attached_at_ms = CREATED_AT_MS + 100;
    let attached = store
        .attach_card_to_turn_cutoff(
            &opened.cutoff.id,
            &CardAuthorScope::Host,
            &authoring,
            ids.clone(),
            attached_at_ms,
        )
        .expect("attach card");
    assert_eq!(attached.cutoff.id, opened.cutoff.id);
    assert_eq!(
        attached.cutoff.card_id.as_deref(),
        Some(ids.card_id.as_str())
    );
    assert_eq!(attached.committed_events.len(), 1);
    let card_event = &attached.committed_events[0];
    assert_eq!(card_event.event_type, EVENT_CARD_CREATED);
    assert_eq!(card_event.seq, 2);
    assert_eq!(card_event.created_at_ms, attached_at_ms);
    assert_eq!(
        card_event.refs.card_id.as_deref(),
        Some(ids.card_id.as_str())
    );

    let open = store
        .get_open_turn_cutoff(&session_id)
        .expect("open lookup")
        .expect("cutoff stays open");
    assert_eq!(open.card_id.as_deref(), Some(ids.card_id.as_str()));
    let card = store
        .card_by_id(&ids.card_id)
        .expect("card lookup")
        .expect("attached card");
    assert_eq!(card.created_at_ms, attached_at_ms);
    assert_eq!(card.author, CardAuthor::Host);
    assert_eq!(store.events(&events_query()).expect("events").len(), 2);

    let duplicate_ids = CardIds {
        card_id: entity(923),
        revision_id: entity(924),
    };
    let duplicate_authoring = recovery_authoring(&session_id, &opened.cutoff.id);
    let error = store
        .attach_card_to_turn_cutoff(
            &opened.cutoff.id,
            &CardAuthorScope::Host,
            &duplicate_authoring,
            duplicate_ids.clone(),
            attached_at_ms + 100,
        )
        .expect_err("second card attach must be refused");
    assert!(
        matches!(error, StoreError::Conflict),
        "unexpected error: {error:?}"
    );
    assert_eq!(
        store
            .card_by_id(&duplicate_ids.card_id)
            .expect("card lookup"),
        None
    );
    assert_eq!(store.events(&events_query()).expect("events").len(), 2);

    let missing_id = new_turn_cutoff_id();
    let missing_ids = CardIds {
        card_id: entity(925),
        revision_id: entity(926),
    };
    let missing_authoring = recovery_authoring(&session_id, &missing_id);
    let missing_error = store
        .attach_card_to_turn_cutoff(
            &missing_id,
            &CardAuthorScope::Host,
            &missing_authoring,
            missing_ids.clone(),
            attached_at_ms + 200,
        )
        .expect_err("missing cutoff attach must be refused");
    assert!(
        matches!(missing_error, StoreError::NotFound),
        "unexpected error: {missing_error:?}"
    );
    assert_eq!(
        store.card_by_id(&missing_ids.card_id).expect("card lookup"),
        None
    );
}

#[test]
fn attached_recovery_card_stays_open_until_withdrawal_dismisses_cutoff() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "attached-withdraw-session");

    let mut input = full_input(&session_id);
    input.card_id = None;
    let opened = store.open_turn_cutoff(input).expect("open cutoff");

    let ids = CardIds {
        card_id: entity(931),
        revision_id: entity(932),
    };
    let authoring = recovery_authoring(&session_id, &opened.cutoff.id);
    let attached_at_ms = CREATED_AT_MS + 100;
    store
        .attach_card_to_turn_cutoff(
            &opened.cutoff.id,
            &CardAuthorScope::Host,
            &authoring,
            ids.clone(),
            attached_at_ms,
        )
        .expect("attach recovery card");
    assert!(
        store.session_is_paused(&session_id).expect("paused"),
        "attaching a recovery Card keeps the cutoff open"
    );

    let withdrawn_at_ms = CREATED_AT_MS + 400;
    let outcome = store
        .withdraw_card(&CardAuthorScope::Host, &ids.card_id, withdrawn_at_ms)
        .expect("withdraw attached card");
    assert_eq!(outcome.committed_events.len(), 2);
    assert_eq!(outcome.committed_events[0].event_type, EVENT_CARD_WITHDRAWN);
    assert_eq!(
        outcome.committed_events[1].event_type,
        EVENT_TURN_CUTOFF_DISMISSED
    );
    assert_eq!(outcome.committed_events[1].created_at_ms, withdrawn_at_ms);
    let cutoff = store
        .get_turn_cutoff(&opened.cutoff.id)
        .expect("cutoff")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Dismissed);
    assert!(!store.session_is_paused(&session_id).expect("paused"));
    let expected_payload = EventPayload::from_turn_cutoff_dismissed(&TurnCutoffDismissedPayload {
        cutoff_id: opened.cutoff.id.clone(),
        session_id: session_id.clone(),
        kind: opened.cutoff.kind,
        status: TurnCutoffStatus::Dismissed,
    });
    assert_eq!(outcome.committed_events[1].payload, expected_payload);
    assert_eq!(
        outcome.committed_events[1].refs.card_id.as_deref(),
        Some(ids.card_id.as_str())
    );
    store.close_clean().expect("close clean");
}

#[test]
fn open_turn_cutoff_round_trips_role_and_provider_context_through_reads() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let context_session = new_session_id();
    let plain_session = new_session_id();
    open_session(&store, &context_session, "context-session");
    open_session(&store, &plain_session, "plain-session");

    let mut input = full_input(&context_session);
    input.role = Some(ModelRole::Drone);
    input.provider = Some(Provider::Deepseek);
    let opened = store
        .open_turn_cutoff(input)
        .expect("open cutoff with context");
    let plain = store
        .open_turn_cutoff(full_input(&plain_session))
        .expect("open cutoff without context");

    // The wire cut-off read back by id never carries the store-only context.
    assert_eq!(
        store
            .get_open_turn_cutoff(&context_session)
            .expect("get open cutoff"),
        Some(opened.cutoff.clone())
    );

    let listed = store.list_open_turn_cutoffs().expect("list open cutoffs");
    assert_eq!(listed.len(), 2);
    let context_entry = listed
        .iter()
        .find(|entry| entry.cutoff.session_id == context_session)
        .expect("context entry");
    assert_eq!(context_entry.cutoff, opened.cutoff);
    assert_eq!(context_entry.role, Some(ModelRole::Drone));
    assert_eq!(context_entry.provider, Some(Provider::Deepseek));
    let plain_entry = listed
        .iter()
        .find(|entry| entry.cutoff.session_id == plain_session)
        .expect("plain entry");
    assert_eq!(plain_entry.cutoff, plain.cutoff);
    assert_eq!(plain_entry.role, None);
    assert_eq!(plain_entry.provider, None);

    // Persisted context survives closing and reopening the store.
    store.close_clean().expect("close clean");
    let reopened = Store::open(&db).expect("reopen store");
    let listed = reopened
        .list_open_turn_cutoffs()
        .expect("list after reopen");
    assert_eq!(listed.len(), 2);
    let context_entry = listed
        .iter()
        .find(|entry| entry.cutoff.session_id == context_session)
        .expect("context entry after reopen");
    assert_eq!(context_entry.role, Some(ModelRole::Drone));
    assert_eq!(context_entry.provider, Some(Provider::Deepseek));
    reopened.close_clean().expect("close clean");
}

#[test]
fn list_open_turn_cutoffs_excludes_resolved_and_dismissed_cutoffs() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let resolved_session = new_session_id();
    let dismissed_session = new_session_id();
    let open_survivor = new_session_id();
    open_session(&store, &resolved_session, "resolved-session");
    open_session(&store, &dismissed_session, "dismissed-session");
    open_session(&store, &open_survivor, "open-session");

    let mut resolved_input = full_input(&resolved_session);
    resolved_input.role = Some(ModelRole::SpecialCircumstances);
    resolved_input.provider = Some(Provider::Zai);
    let resolved = store
        .open_turn_cutoff(resolved_input)
        .expect("open cutoff later resolved");
    let dismissed = store
        .open_turn_cutoff(full_input(&dismissed_session))
        .expect("open cutoff later dismissed");
    let mut survivor_input = full_input(&open_survivor);
    survivor_input.role = Some(ModelRole::Mind);
    survivor_input.provider = Some(Provider::Deepseek);
    let survivor = store
        .open_turn_cutoff(survivor_input)
        .expect("open cutoff that stays open");

    store
        .resolve_turn_cutoff(&resolved.cutoff.id, RESOLVED_AT_MS)
        .expect("resolve cutoff");
    store
        .dismiss_turn_cutoff(&dismissed.cutoff.id, RESOLVED_AT_MS)
        .expect("dismiss cutoff");

    let listed = store.list_open_turn_cutoffs().expect("list open cutoffs");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].cutoff.id, survivor.cutoff.id);
    assert_eq!(listed[0].cutoff.session_id, open_survivor);
    assert_eq!(listed[0].role, Some(ModelRole::Mind));
    assert_eq!(listed[0].provider, Some(Provider::Deepseek));

    // With no open row left, the list is empty rather than an error.
    store
        .resolve_turn_cutoff(&survivor.cutoff.id, RESOLVED_AT_MS)
        .expect("resolve last cutoff");
    assert!(
        store
            .list_open_turn_cutoffs()
            .expect("list after all closed")
            .is_empty()
    );
    store.close_clean().expect("close clean");
}

#[test]
fn upgrades_version_8_database_leaving_existing_cutoff_context_null() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    {
        let conn = Connection::open(&db).expect("direct open");
        for migration in [
            include_str!("../migrations/0001_baseline.sql"),
            include_str!("../migrations/0002_cards.sql"),
            include_str!("../migrations/0003_cards_resolution.sql"),
            include_str!("../migrations/0004_card_freeze.sql"),
            include_str!("../migrations/0005_card_evidence.sql"),
            include_str!("../migrations/0006_card_threads_read_state.sql"),
            include_str!("../migrations/0007_sessions.sql"),
            include_str!("../migrations/0008_turn_cutoffs.sql"),
        ] {
            conn.execute_batch(migration).expect("apply migration");
        }
        conn.execute_batch("PRAGMA user_version = 8;")
            .expect("set version");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('record_id', 'test-record')",
            [],
        )
        .expect("meta");
        insert_existing_session(&conn, "s-legacy", "legacy-dir");
        assert!(
            insert_cutoff(
                &conn,
                "legacy-open",
                "s-legacy",
                "unknown",
                "open",
                100,
                None
            )
            .is_ok()
        );
    }

    let store = Store::open(&db).expect("open upgrades database");
    let listed = store.list_open_turn_cutoffs().expect("list after upgrade");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].cutoff.id, "legacy-open");
    assert_eq!(listed[0].cutoff.session_id, "s-legacy");
    assert_eq!(listed[0].role, None);
    assert_eq!(listed[0].provider, None);
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));
}

#[test]
fn open_turn_cutoff_refuses_non_chat_provider_context_without_writing() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "jev-context-session");

    let mut input = full_input(&session_id);
    input.role = Some(ModelRole::SubMind);
    input.provider = Some(Provider::LocalJev);
    let error = store
        .open_turn_cutoff(input)
        .expect_err("non-chat provider context refused");
    assert!(
        matches!(error, StoreError::InvalidInput(_)),
        "unexpected error: {error:?}"
    );

    // The refusal writes nothing: no row, no event, Session not paused.
    assert!(
        store
            .get_open_turn_cutoff(&session_id)
            .expect("get open cutoff")
            .is_none()
    );
    assert!(store.events(&events_query()).expect("events").is_empty());
    assert!(!store.session_is_paused(&session_id).expect("paused check"));
    store.close_clean().expect("close clean");
}

#[test]
fn provider_key_status_with_recovery_revises_linked_open_card_and_reclassifies_cutoff() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "revise-session");

    let cutoff_id = new_turn_cutoff_id();
    let card_ids = CardIds {
        card_id: entity(941),
        revision_id: entity(942),
    };
    let mut input = full_input(&session_id);
    input.kind = CutoffKind::AuthMissing;
    input.card_id = Some(card_ids.card_id.clone());
    input.role = Some(ModelRole::Drone);
    input.provider = Some(Provider::Deepseek);
    let add_key_authoring = CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        session_id: Some(session_id.clone()),
        title: "Add your DeepSeek key".to_string(),
        body: "Tessik can't use DeepSeek because no API key is saved. Add one in Settings; the unfinished turn will run again once the key is verified.".to_string(),
        actions: vec![CardActionAuthoring {
            id: "open_settings".to_string(),
            label: "Open Settings".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: Some(CardEffect::OpenProviderSettings(
                CardEffectOpenProviderSettings {
                    provider: Provider::Deepseek,
                },
            )),
        }],
        evidence: None,
    };
    let opened = store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            input,
            &CardAuthorScope::Host,
            &add_key_authoring,
            card_ids.clone(),
        )
        .expect("open cutoff with card");
    assert_eq!(opened.cutoff.kind, CutoffKind::AuthMissing);

    let rejected_revision_id = entity(943);
    let rejected_body = "DeepSeek did not accept the saved API key. Replace it in Settings; the unfinished turn will run again once the key is verified.";
    let outcome = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-revise-open-card",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Rejected,
                },
                RESOLVED_AT_MS,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: cutoff_id.clone(),
                    created_at_ms: RESOLVED_AT_MS,
                    card: AuthRejectionCardChange::ReviseOpenCard {
                        revision_id: rejected_revision_id.clone(),
                        change: CardRevisionChange {
                            title: Some("Your DeepSeek key was rejected".to_string()),
                            body: Some(rejected_body.to_string()),
                            actions: Some(vec![CardActionAuthoring {
                                id: "replace_key".to_string(),
                                label: "Replace key".to_string(),
                                default: Some(true),
                                danger: None,
                                declines: None,
                                effect: Some(CardEffect::OpenProviderSettings(
                                    CardEffectOpenProviderSettings {
                                        provider: Provider::Deepseek,
                                    },
                                )),
                            }]),
                            evidence: None,
                        },
                    },
                }],
            },
        )
        .expect("combined auth rejection commit");

    // The cut-off is reclassified in place: still open, same card link, context kept.
    let cutoff_after = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff lookup")
        .expect("reclassified cutoff");
    assert_eq!(cutoff_after.id, cutoff_id);
    assert_eq!(cutoff_after.kind, CutoffKind::AuthRejected);
    assert_eq!(cutoff_after.status, TurnCutoffStatus::Open);
    assert_eq!(
        cutoff_after.card_id.as_deref(),
        Some(card_ids.card_id.as_str())
    );
    assert_eq!(cutoff_after.created_at, CREATED_AT_RFC3339);
    assert_eq!(cutoff_after.resolved_at, None);
    let listed = store.list_open_turn_cutoffs().expect("list open cutoffs");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].role, Some(ModelRole::Drone));
    assert_eq!(listed[0].provider, Some(Provider::Deepseek));

    // Provider status commits first, then the card_revised event carrying the
    // caller content.
    assert_eq!(outcome.committed_events.len(), 2);
    assert_eq!(
        outcome.committed_events[0].event_type,
        EVENT_PROVIDER_STATUS_CHANGED
    );
    let event = &outcome.committed_events[1];
    assert_eq!(event.event_type, EVENT_CARD_REVISED);
    assert_eq!(event.seq, 4);
    assert_eq!(event.created_at_ms, RESOLVED_AT_MS);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(
        event.refs.card_id.as_deref(),
        Some(card_ids.card_id.as_str())
    );
    assert_eq!(
        event.payload,
        EventPayload::from_card_revised(&CardRevisedPayload {
            card_id: card_ids.card_id.clone(),
            revision_id: rejected_revision_id.clone(),
            title: "Your DeepSeek key was rejected".to_string(),
            status: CardStatus::Open,
        })
    );

    // The linked Card keeps its id and gains an immutable revision with the
    // caller's auth_rejected wording; the prior revision is untouched.
    let card = store
        .card_by_id(&card_ids.card_id)
        .expect("card lookup")
        .expect("revised card");
    assert_eq!(card.title, "Your DeepSeek key was rejected");
    assert_eq!(card.current_revision_id, rejected_revision_id);
    assert_eq!(card.status, CardStatus::Open);
    assert_eq!(card.updated_at_ms, RESOLVED_AT_MS);
    let revised = store
        .card_revision(&card_ids.card_id, &rejected_revision_id)
        .expect("revision lookup")
        .expect("revised revision");
    assert_eq!(revised.revision_number, 2);
    assert_eq!(revised.body, rejected_body);
    let original = store
        .card_revision(&card_ids.card_id, &card_ids.revision_id)
        .expect("original revision lookup")
        .expect("original revision intact");
    assert_eq!(original.revision_number, 1);
    assert_eq!(
        original.body,
        "Tessik can't use DeepSeek because no API key is saved. Add one in Settings; the unfinished turn will run again once the key is verified."
    );

    // The Session stays paused and the durable log holds the three events in order.
    assert!(store.session_is_paused(&session_id).expect("paused"));
    let events = store.events(&events_query()).expect("events");
    assert_eq!(events.len(), 4);
    assert_eq!(events[3], *event);

    store.close_clean().expect("close clean");
    let conn = Connection::open(&db).expect("direct open");
    let row: (String, Option<String>, Option<String>) = conn
        .query_row(
            "SELECT kind, role, provider FROM turn_cutoffs WHERE id = ?1",
            params![cutoff_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("cutoff row");
    assert_eq!(
        row,
        (
            "auth_rejected".to_string(),
            Some("drone".to_string()),
            Some("deepseek".to_string())
        )
    );
}

#[test]
fn provider_key_status_with_recovery_replaces_answered_card_relinks_and_answer_resolves_cutoff() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "replace-answer-session");

    // Open an auth_missing cut-off linked to a host Card whose only action opens
    // provider settings; answering it freezes the Card but leaves the cut-off open.
    let cutoff_id = new_turn_cutoff_id();
    let old_ids = CardIds {
        card_id: entity(951),
        revision_id: entity(952),
    };
    let old_body = "Tessik can't use DeepSeek because no API key is saved. Add one in Settings.";
    let mut input = full_input(&session_id);
    input.kind = CutoffKind::AuthMissing;
    input.card_id = Some(old_ids.card_id.clone());
    let add_key_authoring = CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        session_id: Some(session_id.clone()),
        title: "Add your DeepSeek key".to_string(),
        body: old_body.to_string(),
        actions: vec![CardActionAuthoring {
            id: "open_settings".to_string(),
            label: "Open Settings".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: Some(CardEffect::OpenProviderSettings(
                CardEffectOpenProviderSettings {
                    provider: Provider::Deepseek,
                },
            )),
        }],
        evidence: None,
    };
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            input,
            &CardAuthorScope::Host,
            &add_key_authoring,
            old_ids.clone(),
        )
        .expect("open cutoff with card");

    let answered_at_ms = CREATED_AT_MS + 100;
    store
        .answer_card(AnswerCardInput {
            command_id: "cmd-open-settings".to_string(),
            payload_hash: "hash-open-settings".to_string(),
            card_id: old_ids.card_id.clone(),
            action_id: "open_settings".to_string(),
            answers: Vec::new(),
            source: CardActionSource::HostChrome,
            host_facts: CardEffectHostFacts::default(),
            created_at_ms: answered_at_ms,
        })
        .expect("answer old card");
    let old_card_before = store
        .card_by_id(&old_ids.card_id)
        .expect("card lookup")
        .expect("old card");
    assert_eq!(old_card_before.status, CardStatus::Answered);

    // A rejected verification authors a replacement host Card carrying the
    // auth_rejected wording and a retry action referencing the cut-off.
    let new_ids = CardIds {
        card_id: entity(953),
        revision_id: entity(954),
    };
    let rejected_title = "Your DeepSeek key was rejected";
    let rejected_body = "DeepSeek did not accept the saved API key. Replace it in Settings; the unfinished turn will run again once the key is verified.";
    let replacement_authoring = CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        session_id: Some(session_id.clone()),
        title: rejected_title.to_string(),
        body: rejected_body.to_string(),
        actions: vec![CardActionAuthoring {
            id: "action_retry".to_string(),
            label: "Try again".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: Some(CardEffect::RetryTurn(CardEffectRetryTurn {
                cutoff_id: cutoff_id.clone(),
            })),
        }],
        evidence: None,
    };
    let rejection_at_ms = CREATED_AT_MS + 200;
    let outcome = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-replace-answer",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Rejected,
                },
                rejection_at_ms,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: cutoff_id.clone(),
                    created_at_ms: rejection_at_ms,
                    card: AuthRejectionCardChange::AuthorReplacementCard {
                        authoring: replacement_authoring,
                        ids: new_ids.clone(),
                    },
                }],
            },
        )
        .expect("combined auth rejection replacement commit");

    // The cut-off is reclassified and relinked to the new Card, still open.
    let cutoff_after = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff lookup")
        .expect("relinked cutoff");
    assert_eq!(cutoff_after.id, cutoff_id);
    assert_eq!(cutoff_after.kind, CutoffKind::AuthRejected);
    assert_eq!(cutoff_after.status, TurnCutoffStatus::Open);
    assert_eq!(cutoff_after.created_at, CREATED_AT_RFC3339);
    assert_eq!(cutoff_after.resolved_at, None);
    assert_eq!(
        cutoff_after.card_id.as_deref(),
        Some(new_ids.card_id.as_str())
    );
    let replacement = store
        .card_by_id(&new_ids.card_id)
        .expect("lookup")
        .expect("replacement card");
    assert_eq!(replacement.id, new_ids.card_id);
    assert_eq!(replacement.author, CardAuthor::Host);
    assert_eq!(replacement.title, rejected_title);
    assert_eq!(replacement.status, CardStatus::Open);
    let replacement_revision = store
        .card_revision(&new_ids.card_id, &replacement.current_revision_id)
        .expect("lookup")
        .expect("replacement revision");
    assert_eq!(replacement_revision.body, rejected_body);
    // Provider status commits first, then the replacement Card creation event.
    assert_eq!(outcome.committed_events.len(), 2);
    assert_eq!(
        outcome.committed_events[0].event_type,
        EVENT_PROVIDER_STATUS_CHANGED
    );
    assert_eq!(outcome.committed_events[1].event_type, EVENT_CARD_CREATED);
    assert_eq!(outcome.committed_events[1].created_at_ms, rejection_at_ms);
    assert_eq!(
        outcome.committed_events[1].refs.card_id.as_deref(),
        Some(new_ids.card_id.as_str())
    );

    // The old answered Card is untouched: same id, frozen content, original revision.
    let old_card_after = store
        .card_by_id(&old_ids.card_id)
        .expect("card lookup")
        .expect("old card intact");
    assert_eq!(old_card_after.status, CardStatus::Answered);
    assert_eq!(old_card_after.title, "Add your DeepSeek key");
    assert_eq!(old_card_after.current_revision_id, old_ids.revision_id);
    assert_eq!(old_card_after.answered_at_ms, Some(answered_at_ms));
    let old_revision = store
        .card_revision(&old_ids.card_id, &old_ids.revision_id)
        .expect("revision lookup")
        .expect("old revision");
    assert_eq!(old_revision.body, old_body);

    // The relinked replacement Card answers through the existing path and
    // resolves the cut-off, resuming the Session.
    let resolved = store
        .answer_card(AnswerCardInput {
            command_id: "cmd-retry".to_string(),
            payload_hash: "hash-retry".to_string(),
            card_id: new_ids.card_id.clone(),
            action_id: "action_retry".to_string(),
            answers: Vec::new(),
            source: CardActionSource::HostChrome,
            host_facts: CardEffectHostFacts::default(),
            created_at_ms: RESOLVED_AT_MS,
        })
        .expect("answer replacement card");
    assert_eq!(resolved.committed_events.len(), 2);
    assert_eq!(
        resolved.committed_events[1].event_type,
        EVENT_TURN_CUTOFF_RESOLVED
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff lookup")
        .expect("present");
    assert_eq!(cutoff.status, TurnCutoffStatus::Resolved);
    assert_eq!(cutoff.resolved_at.as_deref(), Some(RESOLVED_AT_RFC3339));
    assert!(!store.session_is_paused(&session_id).expect("paused check"));
    store.close_clean().expect("close clean");
}

#[test]
fn provider_key_status_with_recovery_repeated_rejections_revise_open_card_without_duplicates() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "repeat-session");

    let cutoff_id = new_turn_cutoff_id();
    let card_ids = CardIds {
        card_id: entity(961),
        revision_id: entity(962),
    };
    let mut input = full_input(&session_id);
    input.kind = CutoffKind::AuthMissing;
    input.card_id = Some(card_ids.card_id.clone());
    let authoring = CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        session_id: Some(session_id.clone()),
        title: "Add your DeepSeek key".to_string(),
        body: "Tessik can't use DeepSeek because no API key is saved.".to_string(),
        actions: vec![CardActionAuthoring {
            id: "open_settings".to_string(),
            label: "Open Settings".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: Some(CardEffect::OpenProviderSettings(
                CardEffectOpenProviderSettings {
                    provider: Provider::Deepseek,
                },
            )),
        }],
        evidence: None,
    };
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            input,
            &CardAuthorScope::Host,
            &authoring,
            card_ids.clone(),
        )
        .expect("open cutoff with card");

    let first = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-repeat-1",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS + 100,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: cutoff_id.clone(),
                    created_at_ms: CREATED_AT_MS + 100,
                    card: AuthRejectionCardChange::ReviseOpenCard {
                        revision_id: entity(963),
                        change: CardRevisionChange {
                            title: Some("Your DeepSeek key was rejected".to_string()),
                            body: Some("DeepSeek did not accept the saved API key.".to_string()),
                            actions: None,
                            evidence: None,
                        },
                    },
                }],
            },
        )
        .expect("first rejection");
    assert_eq!(first.committed_events.len(), 2);
    assert_eq!(
        first.committed_events[0].event_type,
        EVENT_PROVIDER_STATUS_CHANGED
    );
    assert_eq!(first.committed_events[1].event_type, EVENT_CARD_REVISED);
    let cutoff_after_first = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff after first rejection");
    assert_eq!(cutoff_after_first.kind, CutoffKind::AuthRejected);
    assert_eq!(
        cutoff_after_first.card_id.as_deref(),
        Some(card_ids.card_id.as_str())
    );
    let revision_two = store
        .card_revision(&card_ids.card_id, &entity(963))
        .expect("lookup")
        .expect("second revision");
    assert_eq!(revision_two.revision_number, 2);

    let second = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-repeat-2",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS + 200,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: cutoff_id.clone(),
                    created_at_ms: CREATED_AT_MS + 200,
                    card: AuthRejectionCardChange::ReviseOpenCard {
                        revision_id: entity(964),
                        change: CardRevisionChange {
                            title: Some("Your DeepSeek key was rejected".to_string()),
                            body: Some(
                                "DeepSeek still did not accept the saved API key.".to_string(),
                            ),
                            actions: None,
                            evidence: None,
                        },
                    },
                }],
            },
        )
        .expect("second rejection");
    assert_eq!(second.committed_events.len(), 2);
    assert_eq!(second.committed_events[1].event_type, EVENT_CARD_REVISED);
    let revision_three = store
        .card_revision(&card_ids.card_id, &entity(964))
        .expect("lookup")
        .expect("third revision");
    assert_eq!(revision_three.revision_number, 3);

    // One Card carries both new revisions; the current revision is the latest.
    let card = store
        .card_by_id(&card_ids.card_id)
        .expect("card lookup")
        .expect("card");
    assert_eq!(card.current_revision_id, entity(964));
    assert_eq!(card.status, CardStatus::Open);
    assert_eq!(store.snapshot().expect("snapshot").cards.len(), 1);
    assert!(store.session_is_paused(&session_id).expect("paused"));

    // Authoring a replacement over an already-open Card is refused so a repeated
    // rejection can never emit a duplicate Card.
    let dup_ids = CardIds {
        card_id: entity(965),
        revision_id: entity(966),
    };
    let dup_authoring = CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        session_id: Some(session_id.clone()),
        title: "Duplicate".to_string(),
        body: "Should never be authored.".to_string(),
        actions: vec![CardActionAuthoring {
            id: "open_settings".to_string(),
            label: "Open Settings".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: Some(CardEffect::OpenProviderSettings(
                CardEffectOpenProviderSettings {
                    provider: Provider::Deepseek,
                },
            )),
        }],
        evidence: None,
    };
    let events_before = store.events(&events_query()).expect("events").len();
    let error = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-repeat-duplicate",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS + 300,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: cutoff_id.clone(),
                    created_at_ms: CREATED_AT_MS + 300,
                    card: AuthRejectionCardChange::AuthorReplacementCard {
                        authoring: dup_authoring,
                        ids: dup_ids.clone(),
                    },
                }],
            },
        )
        .expect_err("replacement over open card must be refused");
    assert!(
        matches!(error, StoreError::RecoveryConflict),
        "unexpected: {error:?}"
    );
    assert_eq!(
        store.card_by_id(&dup_ids.card_id).expect("card lookup"),
        None
    );
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before
    );
    store.close_clean().expect("close clean");
}

#[test]
fn provider_key_status_with_recovery_refuses_invalid_cutoff_state_without_writing() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    fn revise(rev: u128) -> AuthRejectionCardChange {
        AuthRejectionCardChange::ReviseOpenCard {
            revision_id: entity(rev),
            change: CardRevisionChange {
                title: Some("Rejected key".to_string()),
                body: Some("The saved key was rejected.".to_string()),
                actions: None,
                evidence: None,
            },
        }
    }

    // An unknown cut-off id refuses with no write.
    let seq_before = store.snapshot().expect("snapshot").seq;
    let error = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-unknown-cutoff",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS + 100,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: new_turn_cutoff_id(),
                    created_at_ms: CREATED_AT_MS + 100,
                    card: revise(970),
                }],
            },
        )
        .expect_err("unknown cutoff refused");
    assert!(matches!(error, StoreError::NotFound), "{error:?}");
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before);

    // A resolved cut-off refuses with no write.
    let resolved_session = new_session_id();
    open_session(&store, &resolved_session, "resolved-dir");
    let mut auth_input = full_input(&resolved_session);
    auth_input.kind = CutoffKind::AuthMissing;
    auth_input.card_id = None;
    let opened = store
        .open_turn_cutoff(auth_input)
        .expect("open auth cutoff");
    store
        .resolve_turn_cutoff(&opened.cutoff.id, CREATED_AT_MS + 50)
        .expect("resolve cutoff");
    let seq_before = store.snapshot().expect("snapshot").seq;
    let error = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-resolved-cutoff",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS + 100,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: opened.cutoff.id.clone(),
                    created_at_ms: CREATED_AT_MS + 100,
                    card: revise(971),
                }],
            },
        )
        .expect_err("resolved cutoff refused");
    assert!(matches!(error, StoreError::RecoveryConflict), "{error:?}");
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before);

    // A non-auth kind refuses with no write and leaves the row unchanged.
    let rate_session = new_session_id();
    open_session(&store, &rate_session, "rate-dir");
    let mut rate_input = full_input(&rate_session);
    rate_input.card_id = None;
    let rate_opened = store
        .open_turn_cutoff(rate_input)
        .expect("open rate cutoff");
    let seq_before = store.snapshot().expect("snapshot").seq;
    let error = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-non-auth-kind",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS + 100,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: rate_opened.cutoff.id.clone(),
                    created_at_ms: CREATED_AT_MS + 100,
                    card: revise(972),
                }],
            },
        )
        .expect_err("non-auth kind refused");
    assert!(matches!(error, StoreError::InvalidInput(_)), "{error:?}");
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before);
    let rate = store
        .get_turn_cutoff(&rate_opened.cutoff.id)
        .expect("lookup")
        .expect("rate cutoff");
    assert_eq!(rate.kind, CutoffKind::RateLimited);

    // An auth cut-off with no linked Card refuses with no write.
    let unlinked_session = new_session_id();
    open_session(&store, &unlinked_session, "unlinked-dir");
    let mut unlinked = full_input(&unlinked_session);
    unlinked.kind = CutoffKind::AuthMissing;
    unlinked.card_id = None;
    let unlinked_opened = store
        .open_turn_cutoff(unlinked)
        .expect("open unlinked cutoff");
    let seq_before = store.snapshot().expect("snapshot").seq;
    let error = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-unlinked-card",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS + 100,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: unlinked_opened.cutoff.id.clone(),
                    created_at_ms: CREATED_AT_MS + 100,
                    card: revise(973),
                }],
            },
        )
        .expect_err("missing linked card refused");
    assert!(matches!(error, StoreError::NotFound), "{error:?}");
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before);

    // An auth cut-off linked to a nonexistent Card refuses with no write.
    let dangling_session = new_session_id();
    open_session(&store, &dangling_session, "dangling-dir");
    let mut dangling = full_input(&dangling_session);
    dangling.kind = CutoffKind::AuthMissing;
    dangling.card_id = Some(entity(974));
    let dangling_opened = store
        .open_turn_cutoff(dangling)
        .expect("open dangling cutoff");
    let seq_before = store.snapshot().expect("snapshot").seq;
    let error = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-dangling-card",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS + 100,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: dangling_opened.cutoff.id.clone(),
                    created_at_ms: CREATED_AT_MS + 100,
                    card: revise(975),
                }],
            },
        )
        .expect_err("dangling linked card refused");
    assert!(matches!(error, StoreError::NotFound), "{error:?}");
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before);

    store.close_clean().expect("close clean");
}

#[test]
fn provider_key_status_with_recovery_refuses_inconsistent_change_and_bad_inputs() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "inconsistent-session");

    // ReviseOpenCard against a terminal (answered) Card refuses with no write.
    let cutoff_id = new_turn_cutoff_id();
    let card_ids = CardIds {
        card_id: entity(981),
        revision_id: entity(982),
    };
    let mut input = full_input(&session_id);
    input.kind = CutoffKind::AuthMissing;
    input.card_id = Some(card_ids.card_id.clone());
    let authoring = CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        session_id: Some(session_id.clone()),
        title: "Add your DeepSeek key".to_string(),
        body: "Tessik can't use DeepSeek because no API key is saved.".to_string(),
        actions: vec![CardActionAuthoring {
            id: "open_settings".to_string(),
            label: "Open Settings".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: Some(CardEffect::OpenProviderSettings(
                CardEffectOpenProviderSettings {
                    provider: Provider::Deepseek,
                },
            )),
        }],
        evidence: None,
    };
    store
        .open_turn_cutoff_with_card(
            &cutoff_id,
            input,
            &CardAuthorScope::Host,
            &authoring,
            card_ids.clone(),
        )
        .expect("open cutoff with card");
    store
        .answer_card(AnswerCardInput {
            command_id: "cmd-open-settings".to_string(),
            payload_hash: "hash-open-settings".to_string(),
            card_id: card_ids.card_id.clone(),
            action_id: "open_settings".to_string(),
            answers: Vec::new(),
            source: CardActionSource::HostChrome,
            host_facts: CardEffectHostFacts::default(),
            created_at_ms: CREATED_AT_MS + 100,
        })
        .expect("answer card");

    let seq_before = store.snapshot().expect("snapshot").seq;
    let cards_before = store.snapshot().expect("snapshot").cards.len();
    let error = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-revise-terminal-card",
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS + 200,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: cutoff_id.clone(),
                    created_at_ms: CREATED_AT_MS + 200,
                    card: AuthRejectionCardChange::ReviseOpenCard {
                        revision_id: entity(983),
                        change: CardRevisionChange {
                            title: Some("x".to_string()),
                            body: Some("y".to_string()),
                            actions: None,
                            evidence: None,
                        },
                    },
                }],
            },
        )
        .expect_err("revise terminal card refused");
    assert!(matches!(error, StoreError::RecoveryConflict), "{error:?}");
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before);
    assert_eq!(
        store.snapshot().expect("snapshot").cards.len(),
        cards_before
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff");
    assert_eq!(cutoff.kind, CutoffKind::AuthMissing);

    // Invalid recovery inputs refuse with no write; no cut-off required.
    let negative = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-negative-timestamp",
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS + 100,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: new_turn_cutoff_id(),
                    created_at_ms: -1,
                    card: AuthRejectionCardChange::ReviseOpenCard {
                        revision_id: entity(984),
                        change: CardRevisionChange {
                            title: None,
                            body: None,
                            actions: None,
                            evidence: None,
                        },
                    },
                }],
            },
        )
        .expect_err("negative timestamp refused");
    assert!(
        matches!(negative, StoreError::InvalidInput(_)),
        "{negative:?}"
    );

    let empty_cutoff = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-empty-cutoff-id",
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: String::new(),
                    created_at_ms: CREATED_AT_MS,
                    card: AuthRejectionCardChange::ReviseOpenCard {
                        revision_id: entity(985),
                        change: CardRevisionChange {
                            title: None,
                            body: None,
                            actions: None,
                            evidence: None,
                        },
                    },
                }],
            },
        )
        .expect_err("empty cutoff id refused");
    assert!(
        matches!(empty_cutoff, StoreError::InvalidInput(_)),
        "{empty_cutoff:?}"
    );

    let empty_revision = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-empty-revision-id",
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: new_turn_cutoff_id(),
                    created_at_ms: CREATED_AT_MS,
                    card: AuthRejectionCardChange::ReviseOpenCard {
                        revision_id: String::new(),
                        change: CardRevisionChange {
                            title: None,
                            body: None,
                            actions: None,
                            evidence: None,
                        },
                    },
                }],
            },
        )
        .expect_err("empty revision id refused");
    assert!(
        matches!(empty_revision, StoreError::InvalidInput(_)),
        "{empty_revision:?}"
    );

    let empty_card_id = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-empty-card-id",
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Rejected,
                },
                CREATED_AT_MS,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: new_turn_cutoff_id(),
                    created_at_ms: CREATED_AT_MS,
                    card: AuthRejectionCardChange::AuthorReplacementCard {
                        authoring: CardAuthoring {
                            project_id: None,
                            task_id: None,
                            drone_id: None,
                            session_id: Some(session_id.clone()),
                            title: "Title".to_string(),
                            body: "Body".to_string(),
                            actions: Vec::new(),
                            evidence: None,
                        },
                        ids: CardIds {
                            card_id: String::new(),
                            revision_id: entity(986),
                        },
                    },
                }],
            },
        )
        .expect_err("empty replacement card id refused");
    assert!(
        matches!(empty_card_id, StoreError::InvalidInput(_)),
        "{empty_card_id:?}"
    );

    store.close_clean().expect("close clean");
}

fn auth_recovery_card_authoring(session_id: &str, title: &str, body: &str) -> CardAuthoring {
    CardAuthoring {
        project_id: Some(entity(101)),
        task_id: Some(entity(102)),
        drone_id: Some(entity(103)),
        session_id: Some(session_id.to_string()),
        title: title.to_string(),
        body: body.to_string(),
        actions: vec![CardActionAuthoring {
            id: "open_settings".to_string(),
            label: "Open Settings".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: Some(CardEffect::OpenProviderSettings(
                CardEffectOpenProviderSettings {
                    provider: Provider::Deepseek,
                },
            )),
        }],
        evidence: None,
    }
}

fn open_auth_cutoff_with_card(
    store: &Store,
    session_id: &str,
    cutoff_id: &str,
    card_ids: &CardIds,
) {
    let mut input = full_input(session_id);
    input.kind = CutoffKind::AuthMissing;
    input.card_id = Some(card_ids.card_id.clone());
    input.role = Some(ModelRole::Mind);
    input.provider = Some(Provider::Deepseek);
    let authoring = auth_recovery_card_authoring(
        session_id,
        "Add your DeepSeek key",
        "Tessik can't use DeepSeek because no API key is saved.",
    );
    store
        .open_turn_cutoff_with_card(
            cutoff_id,
            input,
            &CardAuthorScope::Host,
            &authoring,
            card_ids.clone(),
        )
        .expect("open auth cutoff with card");
}

fn provider_key_status_input(
    command_id: &str,
    outcome: ProviderKeyStatusOutcome,
    completed_at_ms: i64,
) -> ProviderKeyStatusInput {
    ProviderKeyStatusInput {
        command_id: command_id.to_string(),
        payload_hash: hash('d'),
        provider: Provider::Deepseek,
        outcome,
        completed_at_ms,
    }
}

#[test]
fn provider_key_status_with_recovery_resolves_cutoff_atomically_in_event_order() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "combined-resolve-session");

    let cutoff_id = new_turn_cutoff_id();
    let card_ids = CardIds {
        card_id: entity(1101),
        revision_id: entity(1102),
    };
    open_auth_cutoff_with_card(&store, &session_id, &cutoff_id, &card_ids);
    let seq_before = store.snapshot().expect("snapshot").seq;

    let input = provider_key_status_input(
        "cmd-combined-verify",
        ProviderKeyStatusOutcome::Saved {
            verification: ProviderVerification::Verified,
        },
        RESOLVED_AT_MS,
    );
    let outcome = store
        .provider_key_status_with_recovery(
            input.clone(),
            ProviderKeyRecoveryInput::ResolveCutoffs {
                resolved_at_ms: RESOLVED_AT_MS,
                cutoff_ids: vec![cutoff_id.clone()],
            },
        )
        .expect("combined verified commit");

    let expected_status = ProviderStatus {
        provider: Provider::Deepseek,
        configured: true,
        verification: ProviderVerification::Verified,
    };
    assert_eq!(
        outcome.result,
        CommandResult::ProviderKeySaved(expected_status)
    );
    assert_eq!(outcome.committed_events.len(), 2);
    assert_eq!(
        outcome.committed_events[0].event_type,
        EVENT_PROVIDER_STATUS_CHANGED
    );
    assert_eq!(
        outcome.committed_events[1].event_type,
        EVENT_TURN_CUTOFF_RESOLVED
    );
    assert_eq!(outcome.committed_events[0].seq, seq_before + 1);
    assert_eq!(outcome.committed_events[1].seq, seq_before + 2);
    assert_eq!(outcome.committed_events[0].created_at_ms, RESOLVED_AT_MS);
    assert_eq!(outcome.committed_events[1].created_at_ms, RESOLVED_AT_MS);

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, seq_before + 2);
    assert_eq!(
        snapshot.settings.get("provider_status"),
        Some(&json!({
            "deepseek": {"verification": "verified", "checkedAt": RESOLVED_AT_MS}
        }))
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("cutoff lookup")
        .expect("cutoff row");
    assert_eq!(cutoff.status, TurnCutoffStatus::Resolved);
    assert_eq!(cutoff.resolved_at.as_deref(), Some(RESOLVED_AT_RFC3339));
    assert!(!store.session_is_paused(&session_id).expect("paused check"));
    let events = store.events(&events_query()).expect("events");
    assert_eq!(events.len(), 4);
    assert_eq!(events[2..], outcome.committed_events[..]);
    assert_eq!(
        store
            .lookup_command_receipt("cmd-combined-verify", &hash('d'))
            .expect("receipt lookup"),
        Some(outcome.result.clone())
    );
    store.close_clean().expect("close clean");
}

#[test]
fn provider_key_status_with_recovery_rejects_cards_atomically_in_event_order() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let open_session_id = new_session_id();
    let answered_session_id = new_session_id();
    open_session(&store, &open_session_id, "combined-reject-open");
    open_session(&store, &answered_session_id, "combined-reject-answered");

    let open_cutoff_id = new_turn_cutoff_id();
    let open_card_ids = CardIds {
        card_id: entity(1111),
        revision_id: entity(1112),
    };
    open_auth_cutoff_with_card(&store, &open_session_id, &open_cutoff_id, &open_card_ids);

    let answered_cutoff_id = new_turn_cutoff_id();
    let answered_card_ids = CardIds {
        card_id: entity(1113),
        revision_id: entity(1114),
    };
    open_auth_cutoff_with_card(
        &store,
        &answered_session_id,
        &answered_cutoff_id,
        &answered_card_ids,
    );
    store
        .answer_card(AnswerCardInput {
            command_id: "cmd-combined-answer".to_string(),
            payload_hash: hash('e'),
            card_id: answered_card_ids.card_id.clone(),
            action_id: "open_settings".to_string(),
            answers: Vec::new(),
            source: CardActionSource::HostChrome,
            host_facts: CardEffectHostFacts::default(),
            created_at_ms: CREATED_AT_MS + 100,
        })
        .expect("answer linked card");
    let frozen_answered = store
        .card_by_id(&answered_card_ids.card_id)
        .expect("card lookup")
        .expect("answered card");
    assert_eq!(frozen_answered.status, CardStatus::Answered);

    let rejected_title = "Your DeepSeek key was rejected";
    let rejected_body = "DeepSeek did not accept the saved API key. Replace it in Settings.";
    let revised_revision_id = entity(1115);
    let replacement_ids = CardIds {
        card_id: entity(1116),
        revision_id: entity(1117),
    };
    let revision_change = CardRevisionChange {
        title: Some(rejected_title.to_string()),
        body: Some(rejected_body.to_string()),
        actions: Some(vec![CardActionAuthoring {
            id: "open_settings".to_string(),
            label: "Open Settings".to_string(),
            default: Some(true),
            danger: None,
            declines: None,
            effect: Some(CardEffect::OpenProviderSettings(
                CardEffectOpenProviderSettings {
                    provider: Provider::Deepseek,
                },
            )),
        }]),
        evidence: None,
    };
    let rejection_at_ms = RESOLVED_AT_MS;
    let seq_before = store.snapshot().expect("snapshot").seq;
    let input = provider_key_status_input(
        "cmd-combined-reject",
        ProviderKeyStatusOutcome::Saved {
            verification: ProviderVerification::Rejected,
        },
        rejection_at_ms,
    );
    let outcome = store
        .provider_key_status_with_recovery(
            input,
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![
                    AuthRejectionInput {
                        cutoff_id: open_cutoff_id.clone(),
                        created_at_ms: rejection_at_ms,
                        card: AuthRejectionCardChange::ReviseOpenCard {
                            revision_id: revised_revision_id.clone(),
                            change: revision_change,
                        },
                    },
                    AuthRejectionInput {
                        cutoff_id: answered_cutoff_id.clone(),
                        created_at_ms: rejection_at_ms,
                        card: AuthRejectionCardChange::AuthorReplacementCard {
                            authoring: auth_recovery_card_authoring(
                                &answered_session_id,
                                rejected_title,
                                rejected_body,
                            ),
                            ids: replacement_ids.clone(),
                        },
                    },
                ],
            },
        )
        .expect("combined rejected commit");

    assert_eq!(
        outcome.result,
        CommandResult::ProviderKeySaved(ProviderStatus {
            provider: Provider::Deepseek,
            configured: true,
            verification: ProviderVerification::Rejected,
        })
    );
    let event_types: Vec<&str> = outcome
        .committed_events
        .iter()
        .map(|event| event.event_type.as_str())
        .collect();
    assert_eq!(
        event_types,
        vec![
            EVENT_PROVIDER_STATUS_CHANGED,
            EVENT_CARD_REVISED,
            EVENT_CARD_CREATED
        ]
    );
    assert_eq!(outcome.committed_events[0].seq, seq_before + 1);
    assert_eq!(outcome.committed_events[1].seq, seq_before + 2);
    assert_eq!(outcome.committed_events[2].seq, seq_before + 3);

    let open_cutoff = store
        .get_turn_cutoff(&open_cutoff_id)
        .expect("lookup")
        .expect("open cutoff");
    assert_eq!(open_cutoff.kind, CutoffKind::AuthRejected);
    assert_eq!(open_cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(
        open_cutoff.card_id.as_deref(),
        Some(open_card_ids.card_id.as_str())
    );
    let revised_card = store
        .card_by_id(&open_card_ids.card_id)
        .expect("lookup")
        .expect("revised card");
    assert_eq!(revised_card.current_revision_id, revised_revision_id);
    assert_eq!(revised_card.title, rejected_title);
    let revised_revision = store
        .card_revision(&open_card_ids.card_id, &revised_revision_id)
        .expect("lookup")
        .expect("revised revision");
    assert_eq!(revised_revision.body, rejected_body);

    let answered_cutoff = store
        .get_turn_cutoff(&answered_cutoff_id)
        .expect("lookup")
        .expect("answered cutoff");
    assert_eq!(answered_cutoff.kind, CutoffKind::AuthRejected);
    assert_eq!(answered_cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(
        answered_cutoff.card_id.as_deref(),
        Some(replacement_ids.card_id.as_str())
    );
    let replacement = store
        .card_by_id(&replacement_ids.card_id)
        .expect("lookup")
        .expect("replacement card");
    assert_eq!(replacement.author, CardAuthor::Host);
    assert_eq!(replacement.title, rejected_title);
    assert_eq!(
        store
            .card_by_id(&answered_card_ids.card_id)
            .expect("lookup")
            .expect("frozen card"),
        frozen_answered
    );

    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.seq, seq_before + 3);
    assert_eq!(
        snapshot.settings.get("provider_status"),
        Some(&json!({
            "deepseek": {"verification": "rejected", "checkedAt": rejection_at_ms}
        }))
    );
    assert_eq!(
        store
            .lookup_command_receipt("cmd-combined-reject", &hash('d'))
            .expect("receipt lookup"),
        Some(outcome.result.clone())
    );
    assert!(store.session_is_paused(&open_session_id).expect("paused"));
    assert!(
        store
            .session_is_paused(&answered_session_id)
            .expect("paused")
    );
    let events = store.events(&events_query()).expect("events");
    assert_eq!(events[events.len() - 3..], outcome.committed_events[..]);
    store.close_clean().expect("close clean");
}

#[test]
fn provider_key_status_with_recovery_replay_ignores_new_open_cutoff_and_emits_no_events() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_a = new_session_id();
    let session_b = new_session_id();
    open_session(&store, &session_a, "combined-replay-a");
    open_session(&store, &session_b, "combined-replay-b");

    let cutoff_a = new_turn_cutoff_id();
    let card_a = CardIds {
        card_id: entity(1121),
        revision_id: entity(1122),
    };
    open_auth_cutoff_with_card(&store, &session_a, &cutoff_a, &card_a);

    let input = provider_key_status_input(
        "cmd-combined-replay",
        ProviderKeyStatusOutcome::Verified {
            verification: ProviderVerification::Verified,
        },
        RESOLVED_AT_MS,
    );
    let first = store
        .provider_key_status_with_recovery(
            input.clone(),
            ProviderKeyRecoveryInput::ResolveCutoffs {
                resolved_at_ms: RESOLVED_AT_MS,
                cutoff_ids: vec![cutoff_a.clone()],
            },
        )
        .expect("first combined commit");
    assert_eq!(first.committed_events.len(), 2);

    let cutoff_b = new_turn_cutoff_id();
    let card_b = CardIds {
        card_id: entity(1123),
        revision_id: entity(1124),
    };
    open_auth_cutoff_with_card(&store, &session_b, &cutoff_b, &card_b);
    let seq_before_replay = store.snapshot().expect("snapshot").seq;
    let events_before_replay = store.events(&events_query()).expect("events");

    let replay = store
        .provider_key_status_with_recovery(
            input,
            ProviderKeyRecoveryInput::ResolveCutoffs {
                resolved_at_ms: RESOLVED_AT_MS + 500,
                cutoff_ids: vec![cutoff_b.clone()],
            },
        )
        .expect("replay");
    assert_eq!(replay.result, first.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(store.snapshot().expect("snapshot").seq, seq_before_replay);
    assert_eq!(
        store.events(&events_query()).expect("events"),
        events_before_replay
    );
    let replay_cutoff = store
        .get_turn_cutoff(&cutoff_b)
        .expect("lookup")
        .expect("cutoff b");
    assert_eq!(replay_cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(replay_cutoff.kind, CutoffKind::AuthMissing);
    assert!(store.session_is_paused(&session_b).expect("paused"));
    assert_eq!(
        store
            .lookup_command_receipt("cmd-combined-replay", &hash('d'))
            .expect("receipt lookup"),
        Some(first.result.clone())
    );
    store.close_clean().expect("close clean");
}

#[test]
fn provider_key_status_with_recovery_invalid_item_rolls_back_all_writes() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "combined-rollback-session");
    let cutoff_id = new_turn_cutoff_id();
    let card_ids = CardIds {
        card_id: entity(1131),
        revision_id: entity(1132),
    };
    open_auth_cutoff_with_card(&store, &session_id, &cutoff_id, &card_ids);

    let seq_before = store.snapshot().expect("snapshot").seq;
    let events_before = store.events(&events_query()).expect("events");
    let input = provider_key_status_input(
        "cmd-combined-rollback",
        ProviderKeyStatusOutcome::Saved {
            verification: ProviderVerification::Verified,
        },
        RESOLVED_AT_MS,
    );
    let error = store
        .provider_key_status_with_recovery(
            input,
            ProviderKeyRecoveryInput::ResolveCutoffs {
                resolved_at_ms: RESOLVED_AT_MS,
                cutoff_ids: vec![cutoff_id.clone(), entity(1999)],
            },
        )
        .expect_err("unknown recovery cutoff must roll back");
    assert!(matches!(error, StoreError::NotFound), "{error:?}");

    let snapshot = store.snapshot().expect("snapshot after rollback");
    assert_eq!(snapshot.seq, seq_before);
    assert!(!snapshot.settings.contains_key("provider_status"));
    assert_eq!(
        store.events(&events_query()).expect("events"),
        events_before
    );
    assert_eq!(
        store
            .lookup_command_receipt("cmd-combined-rollback", &hash('d'))
            .expect("receipt lookup"),
        None
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(cutoff.status, TurnCutoffStatus::Open);
    assert_eq!(cutoff.kind, CutoffKind::AuthMissing);

    let mismatched = [
        provider_key_status_input(
            "cmd-combined-mismatch-unverified",
            ProviderKeyStatusOutcome::Saved {
                verification: ProviderVerification::Unverified,
            },
            RESOLVED_AT_MS,
        ),
        provider_key_status_input(
            "cmd-combined-mismatch-missing",
            ProviderKeyStatusOutcome::MissingKey,
            RESOLVED_AT_MS,
        ),
        provider_key_status_input(
            "cmd-combined-mismatch-removed",
            ProviderKeyStatusOutcome::Removed,
            RESOLVED_AT_MS,
        ),
    ];
    for input in mismatched {
        let error = store
            .provider_key_status_with_recovery(
                input,
                ProviderKeyRecoveryInput::ResolveCutoffs {
                    resolved_at_ms: RESOLVED_AT_MS,
                    cutoff_ids: vec![cutoff_id.clone()],
                },
            )
            .expect_err("mismatched recovery outcome refused");
        assert!(matches!(error, StoreError::InvalidInput(_)), "{error:?}");
    }
    let error = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-mismatch-reject",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Verified,
                },
                RESOLVED_AT_MS,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: cutoff_id.clone(),
                    created_at_ms: RESOLVED_AT_MS,
                    card: AuthRejectionCardChange::ReviseOpenCard {
                        revision_id: entity(1133),
                        change: CardRevisionChange {
                            title: Some("Title".to_string()),
                            body: Some("Body".to_string()),
                            actions: None,
                            evidence: None,
                        },
                    },
                }],
            },
        )
        .expect_err("rejected recovery with verified outcome refused");
    assert!(matches!(error, StoreError::InvalidInput(_)), "{error:?}");
    let snapshot = store.snapshot().expect("snapshot unchanged");
    assert_eq!(snapshot.seq, seq_before);
    assert!(!snapshot.settings.contains_key("provider_status"));
    assert_eq!(
        store.events(&events_query()).expect("events"),
        events_before
    );
    store.close_clean().expect("close clean");
}

#[test]
fn provider_key_combined_resolve_refuses_as_recovery_conflict_once_cutoff_is_resolved() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let session_id = new_session_id();
    open_session(&store, &session_id, "combined-conflict-resolve-session");

    let cutoff_id = new_turn_cutoff_id();
    let card_ids = CardIds {
        card_id: entity(1201),
        revision_id: entity(1202),
    };
    open_auth_cutoff_with_card(&store, &session_id, &cutoff_id, &card_ids);

    // A concurrent actor resolves the planned cut-off after recovery planning
    // but before the combined commit reaches it.
    store
        .resolve_turn_cutoff(&cutoff_id, CREATED_AT_MS + 50)
        .expect("resolve cutoff");

    let seq_before = store.snapshot().expect("snapshot").seq;
    let events_before = store.events(&events_query()).expect("events");
    let input = provider_key_status_input(
        "cmd-combined-conflict-resolve",
        ProviderKeyStatusOutcome::Verified {
            verification: ProviderVerification::Verified,
        },
        RESOLVED_AT_MS,
    );
    let error = store
        .provider_key_status_with_recovery(
            input,
            ProviderKeyRecoveryInput::ResolveCutoffs {
                resolved_at_ms: RESOLVED_AT_MS,
                cutoff_ids: vec![cutoff_id.clone()],
            },
        )
        .expect_err("stale planned cutoff must refuse the combined commit");
    assert!(
        matches!(error, StoreError::RecoveryConflict),
        "unexpected: {error:?}"
    );

    // The whole command rolls back: no provider status, receipt, or events, and
    // the cut-off keeps the concurrent resolution.
    let snapshot = store.snapshot().expect("snapshot after refusal");
    assert_eq!(snapshot.seq, seq_before);
    assert!(!snapshot.settings.contains_key("provider_status"));
    assert_eq!(
        store.events(&events_query()).expect("events"),
        events_before
    );
    assert_eq!(
        store
            .lookup_command_receipt("cmd-combined-conflict-resolve", &hash('d'))
            .expect("receipt lookup"),
        None
    );
    let cutoff = store
        .get_turn_cutoff(&cutoff_id)
        .expect("lookup")
        .expect("cutoff row");
    assert_eq!(cutoff.status, TurnCutoffStatus::Resolved);
    store.close_clean().expect("close clean");
}

#[test]
fn provider_key_combined_reject_refuses_as_recovery_conflict_when_linked_card_state_changed() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    // Case 1: the planned revision targets a Card answered after planning.
    let answered_session = new_session_id();
    open_session(&store, &answered_session, "combined-conflict-answered");
    let answered_cutoff = new_turn_cutoff_id();
    let answered_card_ids = CardIds {
        card_id: entity(1211),
        revision_id: entity(1212),
    };
    open_auth_cutoff_with_card(
        &store,
        &answered_session,
        &answered_cutoff,
        &answered_card_ids,
    );
    store
        .answer_card(AnswerCardInput {
            command_id: "cmd-combined-answer-before-commit".to_string(),
            payload_hash: hash('e'),
            card_id: answered_card_ids.card_id.clone(),
            action_id: "open_settings".to_string(),
            answers: Vec::new(),
            source: CardActionSource::HostChrome,
            host_facts: CardEffectHostFacts::default(),
            created_at_ms: CREATED_AT_MS + 50,
        })
        .expect("answer linked card");

    let seq_before = store.snapshot().expect("snapshot").seq;
    let events_before = store.events(&events_query()).expect("events");
    let error = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-conflict-revise",
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Rejected,
                },
                RESOLVED_AT_MS,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: answered_cutoff.clone(),
                    created_at_ms: RESOLVED_AT_MS,
                    card: AuthRejectionCardChange::ReviseOpenCard {
                        revision_id: entity(1213),
                        change: CardRevisionChange {
                            title: Some("Your DeepSeek key was rejected".to_string()),
                            body: Some("Replace the saved API key.".to_string()),
                            actions: None,
                            evidence: None,
                        },
                    },
                }],
            },
        )
        .expect_err("revision over an answered card must refuse");
    assert!(
        matches!(error, StoreError::RecoveryConflict),
        "unexpected: {error:?}"
    );
    let snapshot = store.snapshot().expect("snapshot after revise refusal");
    assert_eq!(snapshot.seq, seq_before);
    assert!(!snapshot.settings.contains_key("provider_status"));
    assert_eq!(
        store.events(&events_query()).expect("events"),
        events_before
    );
    assert_eq!(
        store
            .lookup_command_receipt("cmd-combined-conflict-revise", &hash('d'))
            .expect("receipt lookup"),
        None
    );
    let cutoff = store
        .get_turn_cutoff(&answered_cutoff)
        .expect("lookup")
        .expect("answered cutoff");
    assert_eq!(cutoff.kind, CutoffKind::AuthMissing);
    assert_eq!(cutoff.status, TurnCutoffStatus::Open);

    // Case 2: the planned replacement targets a Card still open after planning.
    let open_session_id = new_session_id();
    open_session(&store, &open_session_id, "combined-conflict-open");
    let open_cutoff = new_turn_cutoff_id();
    let open_card_ids = CardIds {
        card_id: entity(1221),
        revision_id: entity(1222),
    };
    open_auth_cutoff_with_card(&store, &open_session_id, &open_cutoff, &open_card_ids);

    let seq_before = store.snapshot().expect("snapshot").seq;
    let events_before = store.events(&events_query()).expect("events");
    let cards_before = store.snapshot().expect("snapshot").cards.len();
    let error = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-conflict-replace",
                ProviderKeyStatusOutcome::Saved {
                    verification: ProviderVerification::Rejected,
                },
                RESOLVED_AT_MS,
            ),
            ProviderKeyRecoveryInput::RejectCutoffs {
                rejections: vec![AuthRejectionInput {
                    cutoff_id: open_cutoff.clone(),
                    created_at_ms: RESOLVED_AT_MS,
                    card: AuthRejectionCardChange::AuthorReplacementCard {
                        authoring: auth_recovery_card_authoring(
                            &open_session_id,
                            "Your DeepSeek key was rejected",
                            "Replace the saved API key.",
                        ),
                        ids: CardIds {
                            card_id: entity(1223),
                            revision_id: entity(1224),
                        },
                    },
                }],
            },
        )
        .expect_err("replacement over an open card must refuse");
    assert!(
        matches!(error, StoreError::RecoveryConflict),
        "unexpected: {error:?}"
    );
    let snapshot = store.snapshot().expect("snapshot after replace refusal");
    assert_eq!(snapshot.seq, seq_before);
    assert!(!snapshot.settings.contains_key("provider_status"));
    assert_eq!(snapshot.cards.len(), cards_before);
    assert_eq!(
        store.events(&events_query()).expect("events"),
        events_before
    );
    assert_eq!(
        store
            .lookup_command_receipt("cmd-combined-conflict-replace", &hash('d'))
            .expect("receipt lookup"),
        None
    );
    let cutoff = store
        .get_turn_cutoff(&open_cutoff)
        .expect("lookup")
        .expect("open cutoff");
    assert_eq!(cutoff.kind, CutoffKind::AuthMissing);
    assert_eq!(cutoff.status, TurnCutoffStatus::Open);
    store.close_clean().expect("close clean");
}

#[test]
fn provider_key_combined_duplicate_command_id_different_payload_stays_command_conflict() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let first = store
        .provider_key_status_with_recovery(
            provider_key_status_input(
                "cmd-combined-dup-payload",
                ProviderKeyStatusOutcome::Verified {
                    verification: ProviderVerification::Verified,
                },
                RESOLVED_AT_MS,
            ),
            ProviderKeyRecoveryInput::None,
        )
        .expect("first combined commit");
    let seq_after_first = store.snapshot().expect("snapshot").seq;

    let conflicting = ProviderKeyStatusInput {
        command_id: "cmd-combined-dup-payload".to_string(),
        payload_hash: hash('e'),
        provider: Provider::Deepseek,
        outcome: ProviderKeyStatusOutcome::Verified {
            verification: ProviderVerification::Verified,
        },
        completed_at_ms: RESOLVED_AT_MS,
    };
    let error = store
        .provider_key_status_with_recovery(conflicting, ProviderKeyRecoveryInput::None)
        .expect_err("different payload under one command id must stay a command conflict");
    assert!(matches!(error, StoreError::Conflict), "{error:?}");

    assert_eq!(
        store.snapshot().expect("snapshot").seq,
        seq_after_first,
        "the conflicting retry must roll back completely"
    );
    assert_eq!(
        store
            .lookup_command_receipt("cmd-combined-dup-payload", &hash('d'))
            .expect("receipt lookup"),
        Some(first.result)
    );
    store.close_clean().expect("close clean");
}
