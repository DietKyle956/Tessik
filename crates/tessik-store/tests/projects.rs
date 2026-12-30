use rusqlite::{Connection, params};
use serde_json::json;
use tempfile::tempdir;
use tessik_contract::{
    ActorKind, AutonomyLevel, CommandResult, EVENT_PROJECT_CREATED,
    EVENT_PROJECT_CURVED_BINDING_CHANGED, EVENT_PROJECT_UPDATED, EventActor, EventPayload,
    EventRefs, Project, ProjectKind, ProjectSnapshot,
};
use tessik_store::{
    ClearProjectCurvedBindingInput, CreateProjectInput, EnsurePersonalProjectOutcome, EventsQuery,
    SUPPORTED_SCHEMA_VERSION, SetProjectCurvedBindingInput, Store, StoreError, UpdateProjectInput,
};

const CREATED_AT_MS: i64 = 1_700_000_000_000;
const CREATED_AT_RFC3339: &str = "2023-11-14T22:13:20.000Z";
const UPDATED_AT_MS: i64 = 1_700_000_005_000;
const UPDATED_AT_RFC3339: &str = "2023-11-14T22:13:25.000Z";

const PROJECT_COLUMNS: &[&str] = &[
    "id",
    "key",
    "name",
    "kind",
    "autonomy",
    "default_repo_id",
    "created_at",
    "updated_at",
    "curved_base_url",
    "curved_project_key",
];

fn entity(n: u128) -> String {
    format!("0190d8f0-0000-7000-8000-{n:012x}")
}

fn events_query() -> EventsQuery {
    EventsQuery {
        limit: 100,
        ..EventsQuery::default()
    }
}

fn count_rows(db: &std::path::Path, table: &str) -> i64 {
    let conn = Connection::open(db).expect("direct open");
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .expect("count")
}

fn seed_personal(store: &Store, created_at_ms: i64) -> Project {
    store
        .ensure_personal_project(created_at_ms)
        .expect("seed personal project")
        .project
}

fn create_acme(store: &Store, command_id: &str, payload_hash: &str, created_at_ms: i64) -> Project {
    let outcome = store
        .create_project(CreateProjectInput {
            command_id: command_id.to_string(),
            payload_hash: payload_hash.to_string(),
            key: "ACME".to_string(),
            name: "Acme Operations".to_string(),
            autonomy: None,
            created_at_ms,
        })
        .expect("create project");
    match outcome.result {
        CommandResult::ProjectCreated(project) => project,
        other => panic!("unexpected result: {other:?}"),
    }
}

fn expected_snapshot(project: &Project) -> ProjectSnapshot {
    ProjectSnapshot {
        id: project.id.clone(),
        key: project.key.clone(),
        name: project.name.clone(),
        kind: project.kind,
        autonomy: project.autonomy,
        default_repo_id: project.default_repo_id.clone(),
        created_at: project.created_at.clone(),
        updated_at: project.updated_at.clone(),
        curved_base_url: project.curved_base_url.clone(),
        curved_project_key: project.curved_project_key.clone(),
        repositories: Vec::new(),
    }
}

#[test]
fn migration_creates_projects_table_checks_indexes_and_schema_version() {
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
        .prepare("PRAGMA table_info(projects)")
        .expect("table info");
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get(1))
        .expect("columns")
        .collect::<Result<_, _>>()
        .expect("column names");
    assert_eq!(columns, PROJECT_COLUMNS);

    // Absent-value columns stay nullable so NULL stays distinct from a
    // stored value (default repository and Curved binding).
    let mut notnull_stmt = conn
        .prepare("PRAGMA table_info(projects)")
        .expect("notnull table info");
    let notnull: Vec<(String, i64)> = notnull_stmt
        .query_map([], |row| Ok((row.get(1)?, row.get(3)?)))
        .expect("notnull rows")
        .collect::<Result<_, _>>()
        .expect("notnull values");
    for column in ["default_repo_id", "curved_base_url", "curved_project_key"] {
        let entry = notnull
            .iter()
            .find(|(name, _)| name == column)
            .unwrap_or_else(|| panic!("missing column {column}"));
        assert_eq!(entry.1, 0, "column {column} must be nullable");
    }
    for column in [
        "id",
        "key",
        "name",
        "kind",
        "autonomy",
        "created_at",
        "updated_at",
    ] {
        let entry = notnull
            .iter()
            .find(|(name, _)| name == column)
            .unwrap_or_else(|| panic!("missing column {column}"));
        assert_eq!(entry.1, 1, "column {column} must be NOT NULL");
    }

    // The personal kind admits exactly one row through a partial unique
    // index; the key uniqueness itself is enforced by the UNIQUE column.
    let one_personal_sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'index' \
             AND name = 'idx_projects_one_personal'",
            [],
            |row| row.get(0),
        )
        .expect("partial index sql");
    assert!(
        one_personal_sql.contains("UNIQUE"),
        "index sql: {one_personal_sql}"
    );
    assert!(
        one_personal_sql.contains("WHERE kind = 'personal'"),
        "index sql: {one_personal_sql}"
    );

    // projects references other ledgers by plain ids, matching events.
    let fk_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_foreign_key_list('projects')",
            [],
            |row| row.get(0),
        )
        .expect("foreign keys");
    assert_eq!(fk_count, 0);

    let insert_sql = "INSERT INTO projects (id, key, name, kind, autonomy, default_repo_id, \
         created_at, updated_at, curved_base_url, curved_project_key) \
         VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?6, NULL, NULL)";
    assert!(
        conn.execute(
            insert_sql,
            params!["p1", "ACME", "Acme", "standard", "open_pr", 10i64]
        )
        .is_ok()
    );
    assert!(
        conn.execute(
            insert_sql,
            params![
                "p2",
                "PERSONAL",
                "Personal",
                "personal",
                "local_merge",
                10i64
            ]
        )
        .is_ok()
    );
    // Duplicate key is refused.
    assert!(
        conn.execute(
            insert_sql,
            params!["p3", "ACME", "Other", "standard", "ask", 10i64]
        )
        .is_err()
    );
    // A second personal row is refused.
    assert!(
        conn.execute(
            insert_sql,
            params!["p4", "OTHER", "Second", "personal", "local_merge", 10i64]
        )
        .is_err()
    );
    // Vocabulary checks close kind and autonomy.
    assert!(
        conn.execute(
            insert_sql,
            params!["p5", "BETA", "Beta", "locked", "ask", 10i64]
        )
        .is_err()
    );
    assert!(
        conn.execute(
            insert_sql,
            params!["p6", "BETA", "Beta", "standard", "auto", 10i64]
        )
        .is_err()
    );
    // Key grammar: uppercase letters and digits, 2-10 characters.
    for bad_key in ["acme", "Ab", "1ABC", "A", "ABCDEFGHIJK", "AB-C", "AB C", ""] {
        assert!(
            conn.execute(
                insert_sql,
                params!["p7", bad_key, "Bad", "standard", "ask", 10i64]
            )
            .is_err(),
            "bad key {bad_key:?} must be refused"
        );
    }
    // The personal lock: PERSONAL key, local_merge autonomy, no binding.
    assert!(
        conn.execute(
            "INSERT INTO projects (id, key, name, kind, autonomy, created_at, updated_at) \
             VALUES ('p8', 'PERSONAL', 'Personal', 'personal', 'ask', 10, 10)",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO projects (id, key, name, kind, autonomy, created_at, updated_at) \
             VALUES ('p9', 'OTHER', 'Wrong', 'personal', 'local_merge', 10, 10)",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO projects (id, key, name, kind, autonomy, curved_base_url, \
             curved_project_key, created_at, updated_at) \
             VALUES ('p10', 'PERSONAL', 'Personal', 'personal', 'local_merge', \
             'https://tracker.example.com', 'TES', 10, 10)",
            []
        )
        .is_err()
    );
    // A standard project may never claim the reserved PERSONAL key.
    assert!(
        conn.execute(
            "INSERT INTO projects (id, key, name, kind, autonomy, created_at, updated_at) \
             VALUES ('p11', 'PERSONAL', 'Impersonator', 'standard', 'ask', 10, 10)",
            []
        )
        .is_err()
    );
    // The Curved binding is atomic and HTTPS-normalized.
    assert!(
        conn.execute(
            "INSERT INTO projects (id, key, name, kind, autonomy, curved_base_url, \
             created_at, updated_at) \
             VALUES ('p12', 'BETA', 'Beta', 'standard', 'ask', \
             'https://tracker.example.com', 10, 10)",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO projects (id, key, name, kind, autonomy, curved_base_url, \
             curved_project_key, created_at, updated_at) \
             VALUES ('p13', 'BETA', 'Beta', 'standard', 'ask', \
             'http://tracker.example.com', 'TES', 10, 10)",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO projects (id, key, name, kind, autonomy, curved_base_url, \
             curved_project_key, created_at, updated_at) \
             VALUES ('p14', 'BETA', 'Beta', 'standard', 'ask', \
             'https://tracker.example.com', 'tes', 10, 10)",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO projects (id, key, name, kind, autonomy, curved_base_url, \
             curved_project_key, created_at, updated_at) \
             VALUES ('p15', 'BETA', 'Beta', 'standard', 'ask', \
             'https://tracker.example.com', 'TES', 10, 10)",
            []
        )
        .is_ok()
    );
    // Timestamp and name sanity.
    assert!(
        conn.execute(
            insert_sql,
            params!["p16", "DELTA", "Delta", "standard", "ask", -1i64]
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO projects (id, key, name, kind, autonomy, created_at, updated_at) \
             VALUES ('p17', 'DELTA', '', 'standard', 'ask', 10, 10)",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO projects (id, key, name, kind, autonomy, created_at, updated_at) \
             VALUES ('p18', 'ECHO', 'Echo', 'standard', 'ask', 10, 9)",
            []
        )
        .is_err()
    );
}

#[test]
fn upgrades_version_10_database_adding_projects() {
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
            include_str!("../migrations/0009_turn_cutoff_context.sql"),
            include_str!("../migrations/0010_usage_events.sql"),
        ] {
            conn.execute_batch(migration).expect("apply migration");
        }
        conn.execute_batch("PRAGMA user_version = 10;")
            .expect("set version");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('record_id', 'test-record')",
            [],
        )
        .expect("meta");
        conn.execute(
            "INSERT INTO settings (key, value_json, updated_at) \
             VALUES ('hub_name', '\"Old Hub\"', 10)",
            [],
        )
        .expect("settings");
    }

    let store = Store::open(&db).expect("open upgrades database");
    let snapshot = store.snapshot().expect("snapshot after upgrade");
    assert_eq!(snapshot.record_id, "test-record");
    assert_eq!(snapshot.settings.get("hub_name"), Some(&json!("Old Hub")));
    assert!(snapshot.projects.is_empty());
    let personal = seed_personal(&store, CREATED_AT_MS);
    assert_eq!(personal.key, "PERSONAL");
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));
}

#[test]
fn ensure_personal_project_seeds_once_with_host_event_and_survives_restart() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let outcome: EnsurePersonalProjectOutcome = store
        .ensure_personal_project(CREATED_AT_MS)
        .expect("first seed");
    assert!(outcome.committed);
    assert_eq!(outcome.committed_events.len(), 1);
    let project = &outcome.project;
    assert_eq!(project.key, "PERSONAL");
    assert_eq!(project.name, "Personal");
    assert_eq!(project.kind, ProjectKind::Personal);
    assert_eq!(project.autonomy, AutonomyLevel::LocalMerge);
    assert_eq!(project.default_repo_id, None);
    assert_eq!(project.curved_base_url, None);
    assert_eq!(project.curved_project_key, None);
    assert_eq!(project.created_at, CREATED_AT_RFC3339);
    assert_eq!(project.updated_at, CREATED_AT_RFC3339);
    let parsed = uuid::Uuid::parse_str(&project.id).expect("project id is a UUID");
    assert_eq!(parsed.get_version_num(), 7);
    assert_eq!(project.id, project.id.to_ascii_lowercase());

    let event = &outcome.committed_events[0];
    assert_eq!(event.seq, 1);
    assert_eq!(event.event_type, EVENT_PROJECT_CREATED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, CREATED_AT_MS);
    assert_eq!(
        event.refs,
        EventRefs {
            project_id: Some(project.id.clone()),
            ..EventRefs::default()
        }
    );
    let mut expected_fields = std::collections::BTreeMap::new();
    expected_fields.insert("key".to_string(), json!("PERSONAL"));
    expected_fields.insert("name".to_string(), json!("Personal"));
    expected_fields.insert("kind".to_string(), json!("personal"));
    expected_fields.insert("autonomy".to_string(), json!("local_merge"));
    assert_eq!(
        event.payload,
        EventPayload::from_fields(expected_fields),
        "the seed event carries the compact creation payload"
    );

    // A repeated seed is a no-op: same row, no duplicate event.
    let repeat = store
        .ensure_personal_project(UPDATED_AT_MS)
        .expect("repeat seed");
    assert!(!repeat.committed);
    assert!(repeat.committed_events.is_empty());
    assert_eq!(repeat.project.id, project.id);
    assert_eq!(count_rows(&db, "projects"), 1);
    assert_eq!(count_rows(&db, "command_receipts"), 0);
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        1,
        "a repeated seed must not duplicate the event"
    );

    // Restart: the seeded row survives and seeding stays idempotent.
    store.close_clean().expect("close clean");
    let reopened = Store::open(&db).expect("reopen store");
    let after_restart = reopened
        .ensure_personal_project(UPDATED_AT_MS)
        .expect("restart seed");
    assert!(!after_restart.committed);
    assert_eq!(after_restart.project.id, project.id);
    assert_eq!(count_rows(&db, "projects"), 1);
    assert_eq!(reopened.events(&events_query()).expect("events").len(), 1);

    // A negative timestamp is refused before anything is written.
    let refused = reopened
        .ensure_personal_project(-1)
        .expect_err("negative timestamp");
    assert!(matches!(refused, StoreError::InvalidInput(_)));
    reopened.close_clean().expect("close clean");
}

#[test]
fn create_project_commits_row_event_receipt_and_replays() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let personal = seed_personal(&store, CREATED_AT_MS);

    let outcome = store
        .create_project(CreateProjectInput {
            command_id: "cmd-acme".to_string(),
            payload_hash: "hash-acme".to_string(),
            key: "ACME".to_string(),
            name: "Acme Operations".to_string(),
            autonomy: None,
            created_at_ms: UPDATED_AT_MS,
        })
        .expect("create project");
    let project = match &outcome.result {
        CommandResult::ProjectCreated(project) => project.clone(),
        other => panic!("unexpected result: {other:?}"),
    };
    assert_eq!(project.key, "ACME");
    assert_eq!(project.name, "Acme Operations");
    assert_eq!(project.kind, ProjectKind::Standard);
    // An absent autonomy selects the open_pr default.
    assert_eq!(project.autonomy, AutonomyLevel::OpenPr);
    assert_eq!(project.default_repo_id, None);
    assert_eq!(project.curved_base_url, None);
    assert_eq!(project.curved_project_key, None);
    assert_eq!(project.created_at, UPDATED_AT_RFC3339);
    assert_eq!(project.updated_at, UPDATED_AT_RFC3339);
    let parsed = uuid::Uuid::parse_str(&project.id).expect("project id is a UUID");
    assert_eq!(parsed.get_version_num(), 7);
    assert_ne!(project.id, personal.id);

    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    assert_eq!(event.event_type, EVENT_PROJECT_CREATED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.refs.project_id.as_deref(), Some(project.id.as_str()));
    assert_eq!(event.payload.fields["key"], json!("ACME"));
    assert_eq!(event.payload.fields["name"], json!("Acme Operations"));
    assert_eq!(event.payload.fields["kind"], json!("standard"));
    assert_eq!(event.payload.fields["autonomy"], json!("open_pr"));

    assert_eq!(count_rows(&db, "projects"), 2);
    assert_eq!(count_rows(&db, "command_receipts"), 1);
    let receipt = store
        .lookup_command_receipt("cmd-acme", "hash-acme")
        .expect("receipt lookup")
        .expect("stored receipt");
    assert_eq!(receipt, outcome.result);

    // Wire autonomy spellings parse to the canonical enum value.
    let parsed = store
        .create_project(CreateProjectInput {
            command_id: "cmd-beta".to_string(),
            payload_hash: "hash-beta".to_string(),
            key: "BETA".to_string(),
            name: "Beta Program".to_string(),
            autonomy: Some("local_merge".to_string()),
            created_at_ms: UPDATED_AT_MS,
        })
        .expect("wire autonomy create");
    match &parsed.result {
        CommandResult::ProjectCreated(created) => {
            assert_eq!(created.autonomy, AutonomyLevel::LocalMerge);
        }
        other => panic!("unexpected result: {other:?}"),
    }

    // Replay: the same command id and payload hash return the stored
    // result without committing another row, event, or receipt.
    let replay = store
        .create_project(CreateProjectInput {
            command_id: "cmd-acme".to_string(),
            payload_hash: "hash-acme".to_string(),
            key: "ACME".to_string(),
            name: "Acme Operations".to_string(),
            autonomy: None,
            created_at_ms: UPDATED_AT_MS,
        })
        .expect("replay create");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(count_rows(&db, "projects"), 3);
    assert_eq!(count_rows(&db, "command_receipts"), 2);
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        3,
        "personal + acme + beta events only"
    );

    // A reused command id with a different payload hash conflicts and
    // writes nothing.
    let conflict = store
        .create_project(CreateProjectInput {
            command_id: "cmd-acme".to_string(),
            payload_hash: "different-hash".to_string(),
            key: "ACME".to_string(),
            name: "Renamed".to_string(),
            autonomy: None,
            created_at_ms: UPDATED_AT_MS,
        })
        .expect_err("conflicting payload");
    assert!(matches!(conflict, StoreError::Conflict));
    assert_eq!(count_rows(&db, "projects"), 3);
    assert_eq!(count_rows(&db, "command_receipts"), 2);

    // Envelope refusals never reach the writer.
    let empty_id = store
        .create_project(CreateProjectInput {
            command_id: String::new(),
            payload_hash: "hash".to_string(),
            key: "GAMMA".to_string(),
            name: "Gamma".to_string(),
            autonomy: None,
            created_at_ms: UPDATED_AT_MS,
        })
        .expect_err("empty command id");
    assert!(matches!(empty_id, StoreError::InvalidInput(_)));
    let negative_ts = store
        .create_project(CreateProjectInput {
            command_id: "cmd-gamma".to_string(),
            payload_hash: "hash".to_string(),
            key: "GAMMA".to_string(),
            name: "Gamma".to_string(),
            autonomy: None,
            created_at_ms: -1,
        })
        .expect_err("negative timestamp");
    assert!(matches!(negative_ts, StoreError::InvalidInput(_)));
    assert_eq!(count_rows(&db, "projects"), 3);
    store.close_clean().expect("close clean");
}

#[test]
fn create_project_refuses_invalid_payloads_and_duplicate_keys_writing_nothing() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    seed_personal(&store, CREATED_AT_MS);

    let attempts: [(String, String, String, Option<String>); 8] = [
        ("PERSONAL".into(), "Reserved".into(), "hash".into(), None),
        ("acme".into(), "Lower".into(), "hash".into(), None),
        ("A".into(), "Short".into(), "hash".into(), None),
        ("ABCDEFGHIJK".into(), "Long".into(), "hash".into(), None),
        ("AB-C".into(), "Hyphen".into(), "hash".into(), None),
        ("GAMMA".into(), String::new(), "hash".into(), None),
        ("GAMMA".into(), "   ".into(), "hash".into(), None),
        (
            "GAMMA".into(),
            "Auto".into(),
            "hash".into(),
            Some("automatic".into()),
        ),
    ];
    for (index, (key, name, hash, autonomy)) in attempts.into_iter().enumerate() {
        let refused = store
            .create_project(CreateProjectInput {
                command_id: format!("cmd-invalid-{index}"),
                payload_hash: hash,
                key,
                name,
                autonomy,
                created_at_ms: UPDATED_AT_MS,
            })
            .expect_err("invalid payload refused");
        assert!(
            matches!(refused, StoreError::InvalidInput(_)),
            "attempt {index}: {refused:?}"
        );
    }
    assert_eq!(count_rows(&db, "projects"), 1);
    assert_eq!(count_rows(&db, "command_receipts"), 0);
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        1,
        "only the seed event"
    );

    // A duplicate key conflicts atomically: no row, receipt, or event.
    create_acme(&store, "cmd-acme", "hash-acme", UPDATED_AT_MS);
    let duplicate = store
        .create_project(CreateProjectInput {
            command_id: "cmd-acme-2".to_string(),
            payload_hash: "hash-acme-2".to_string(),
            key: "ACME".to_string(),
            name: "Acme Again".to_string(),
            autonomy: None,
            created_at_ms: UPDATED_AT_MS,
        })
        .expect_err("duplicate key");
    assert!(matches!(duplicate, StoreError::Conflict));
    assert_eq!(count_rows(&db, "projects"), 2);
    assert_eq!(count_rows(&db, "command_receipts"), 1);
    assert!(
        store
            .lookup_command_receipt("cmd-acme-2", "hash-acme-2")
            .expect("receipt lookup")
            .is_none(),
        "a refused duplicate must not store a receipt"
    );
    assert_eq!(store.events(&events_query()).expect("events").len(), 2);
    store.close_clean().expect("close clean");
}

#[test]
fn update_project_mutates_settings_with_event_receipt_and_lock_refusals() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let personal = seed_personal(&store, CREATED_AT_MS);
    let acme = create_acme(&store, "cmd-acme", "hash-acme", UPDATED_AT_MS);

    // Name-only update keeps autonomy and advances updated_at.
    let renamed = store
        .update_project(UpdateProjectInput {
            command_id: "cmd-rename".to_string(),
            payload_hash: "hash-rename".to_string(),
            project_id: acme.id.clone(),
            name: Some("Acme Refined".to_string()),
            autonomy: None,
            created_at_ms: 1_700_000_010_000,
        })
        .expect("rename");
    let renamed_project = match &renamed.result {
        CommandResult::ProjectUpdated(project) => project.clone(),
        other => panic!("unexpected result: {other:?}"),
    };
    assert_eq!(renamed_project.name, "Acme Refined");
    assert_eq!(renamed_project.autonomy, AutonomyLevel::OpenPr);
    assert_eq!(renamed_project.created_at, UPDATED_AT_RFC3339);
    assert_eq!(renamed_project.updated_at, "2023-11-14T22:13:30.000Z");
    assert_eq!(renamed.committed_events.len(), 1);
    assert_eq!(
        renamed.committed_events[0].event_type,
        EVENT_PROJECT_UPDATED
    );
    assert_eq!(
        renamed.committed_events[0].payload.fields["name"],
        json!("Acme Refined")
    );
    assert_eq!(
        renamed.committed_events[0].payload.fields["autonomy"],
        json!("open_pr")
    );
    assert_eq!(
        renamed.committed_events[0].payload.fields["key"],
        json!("ACME")
    );
    assert_eq!(
        renamed.committed_events[0].refs.project_id.as_deref(),
        Some(acme.id.as_str())
    );

    // An autonomy update parses the canonical wire spelling.
    let reposed = store
        .update_project(UpdateProjectInput {
            command_id: "cmd-autonomy".to_string(),
            payload_hash: "hash-autonomy".to_string(),
            project_id: acme.id.clone(),
            name: None,
            autonomy: Some("ask".to_string()),
            created_at_ms: 1_700_000_015_000,
        })
        .expect("autonomy update");
    match &reposed.result {
        CommandResult::ProjectUpdated(project) => {
            assert_eq!(project.autonomy, AutonomyLevel::Ask);
            assert_eq!(project.name, "Acme Refined");
        }
        other => panic!("unexpected result: {other:?}"),
    }
    let listed = store.list_projects().expect("list projects");
    let stored = listed
        .iter()
        .find(|project| project.id == acme.id)
        .expect("acme listed");
    assert_eq!(stored.autonomy, AutonomyLevel::Ask);
    assert_eq!(stored.updated_at, "2023-11-14T22:13:35.000Z");

    // An update carrying no mutable field is refused and writes nothing.
    let events_before = store.events(&events_query()).expect("events").len();
    let empty = store
        .update_project(UpdateProjectInput {
            command_id: "cmd-empty".to_string(),
            payload_hash: "hash-empty".to_string(),
            project_id: acme.id.clone(),
            name: None,
            autonomy: None,
            created_at_ms: 1_700_000_020_000,
        })
        .expect_err("empty update");
    assert!(matches!(empty, StoreError::InvalidInput(_)));
    assert!(
        store
            .lookup_command_receipt("cmd-empty", "hash-empty")
            .expect("receipt lookup")
            .is_none(),
        "a refused update must not store a receipt"
    );
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before
    );

    // An unknown project is NotFound and writes nothing.
    let missing = store
        .update_project(UpdateProjectInput {
            command_id: "cmd-missing".to_string(),
            payload_hash: "hash-missing".to_string(),
            project_id: entity(77),
            name: Some("Ghost".to_string()),
            autonomy: None,
            created_at_ms: 1_700_000_020_000,
        })
        .expect_err("missing project");
    assert!(matches!(missing, StoreError::NotFound));
    assert!(
        store
            .lookup_command_receipt("cmd-missing", "hash-missing")
            .expect("receipt lookup")
            .is_none()
    );

    // The personal Project refuses autonomy changes with the typed lock
    // refusal and leaves no receipt, state, or event behind.
    let locked = store
        .update_project(UpdateProjectInput {
            command_id: "cmd-lock".to_string(),
            payload_hash: "hash-lock".to_string(),
            project_id: personal.id.clone(),
            name: None,
            autonomy: Some("open_pr".to_string()),
            created_at_ms: 1_700_000_020_000,
        })
        .expect_err("personal autonomy lock");
    match locked {
        StoreError::PersonalProjectLocked { field } => assert_eq!(field, "autonomy"),
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(
        store
            .lookup_command_receipt("cmd-lock", "hash-lock")
            .expect("receipt lookup")
            .is_none()
    );
    let unchanged = store
        .project_by_id(&personal.id)
        .expect("read personal")
        .expect("personal row");
    assert_eq!(unchanged.autonomy, AutonomyLevel::LocalMerge);
    assert_eq!(unchanged.updated_at, CREATED_AT_RFC3339);
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before
    );

    // The personal display name stays editable within the same bounds.
    let renamed_personal = store
        .update_project(UpdateProjectInput {
            command_id: "cmd-personal-name".to_string(),
            payload_hash: "hash-personal-name".to_string(),
            project_id: personal.id.clone(),
            name: Some("My Workspace".to_string()),
            autonomy: None,
            created_at_ms: 1_700_000_020_000,
        })
        .expect("personal rename");
    match &renamed_personal.result {
        CommandResult::ProjectUpdated(project) => {
            assert_eq!(project.name, "My Workspace");
            assert_eq!(project.kind, ProjectKind::Personal);
            assert_eq!(project.autonomy, AutonomyLevel::LocalMerge);
        }
        other => panic!("unexpected result: {other:?}"),
    }

    // A timestamp older than creation is refused.
    let stale = store
        .update_project(UpdateProjectInput {
            command_id: "cmd-stale".to_string(),
            payload_hash: "hash-stale".to_string(),
            project_id: acme.id.clone(),
            name: Some("Stale".to_string()),
            autonomy: None,
            created_at_ms: CREATED_AT_MS - 1,
        })
        .expect_err("stale timestamp");
    assert!(matches!(stale, StoreError::InvalidInput(_)));

    // Replay returns the stored result without another event.
    let replay = store
        .update_project(UpdateProjectInput {
            command_id: "cmd-rename".to_string(),
            payload_hash: "hash-rename".to_string(),
            project_id: acme.id.clone(),
            name: Some("Acme Refined".to_string()),
            autonomy: None,
            created_at_ms: 1_700_000_010_000,
        })
        .expect("replay rename");
    assert_eq!(replay.result, renamed.result);
    assert!(replay.committed_events.is_empty());
    store.close_clean().expect("close clean");
}

#[test]
fn project_mutations_refuse_timestamps_before_the_stored_update() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    seed_personal(&store, CREATED_AT_MS);
    let acme = create_acme(&store, "cmd-acme", "hash-acme", UPDATED_AT_MS);

    // Advance `updated_at` past creation with a real mutation.
    let renamed = store
        .update_project(UpdateProjectInput {
            command_id: "cmd-rename".to_string(),
            payload_hash: "hash-rename".to_string(),
            project_id: acme.id.clone(),
            name: Some("Acme Refined".to_string()),
            autonomy: None,
            created_at_ms: 1_700_000_010_000,
        })
        .expect("rename");
    match &renamed.result {
        CommandResult::ProjectUpdated(project) => {
            assert_eq!(project.name, "Acme Refined");
        }
        other => panic!("unexpected result: {other:?}"),
    }
    let events_after_rename = store.events(&events_query()).expect("events").len();

    // A timestamp after creation but before the stored update is refused:
    // `updated_at` never moves backwards, even when the incoming timestamp
    // stays above `created_at`.
    let backwards = store
        .update_project(UpdateProjectInput {
            command_id: "cmd-backwards".to_string(),
            payload_hash: "hash-backwards".to_string(),
            project_id: acme.id.clone(),
            name: Some("Backwards".to_string()),
            autonomy: None,
            created_at_ms: 1_700_000_007_000,
        })
        .expect_err("backwards timestamp");
    assert!(matches!(backwards, StoreError::InvalidInput(_)));
    assert!(
        store
            .lookup_command_receipt("cmd-backwards", "hash-backwards")
            .expect("receipt lookup")
            .is_none()
    );
    let unchanged = store
        .project_by_id(&acme.id)
        .expect("read")
        .expect("row present");
    assert_eq!(unchanged.name, "Acme Refined");
    assert_eq!(unchanged.updated_at, "2023-11-14T22:13:30.000Z");
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_after_rename
    );

    // The binding commands share the same floor; the backwards clear is
    // refused before the idempotent unbound-project branch can succeed.
    let bind_backwards = store
        .set_project_curved_binding(SetProjectCurvedBindingInput {
            command_id: "cmd-bind-backwards".to_string(),
            payload_hash: "hash-bind-backwards".to_string(),
            project_id: acme.id.clone(),
            curved_base_url: "https://tracker.example.com".to_string(),
            curved_project_key: "TES".to_string(),
            created_at_ms: 1_700_000_007_000,
        })
        .expect_err("backwards binding");
    assert!(matches!(bind_backwards, StoreError::InvalidInput(_)));
    let clear_backwards = store
        .clear_project_curved_binding(ClearProjectCurvedBindingInput {
            command_id: "cmd-clear-backwards".to_string(),
            payload_hash: "hash-clear-backwards".to_string(),
            project_id: acme.id.clone(),
            created_at_ms: 1_700_000_007_000,
        })
        .expect_err("backwards clear");
    assert!(matches!(clear_backwards, StoreError::InvalidInput(_)));
    store.close_clean().expect("close clean");
}

#[test]
fn curved_binding_set_and_clear_with_normalization_idempotence_and_locks() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let personal = seed_personal(&store, CREATED_AT_MS);
    let target = create_acme(&store, "cmd-acme", "hash-acme", UPDATED_AT_MS);

    // Setting a binding normalizes the origin: uppercase host folds, the
    // default port disappears, and a trailing slash stays origin-form.
    let bound = store
        .set_project_curved_binding(SetProjectCurvedBindingInput {
            command_id: "cmd-bind".to_string(),
            payload_hash: "hash-bind".to_string(),
            project_id: target.id.clone(),
            curved_base_url: "HTTPS://Tracker.Example.COM:443/".to_string(),
            curved_project_key: "TES".to_string(),
            created_at_ms: 1_700_000_010_000,
        })
        .expect("set binding");
    let bound_project = match &bound.result {
        CommandResult::ProjectCurvedBindingChanged(project) => project.clone(),
        other => panic!("unexpected result: {other:?}"),
    };
    assert_eq!(
        bound_project.curved_base_url.as_deref(),
        Some("https://tracker.example.com")
    );
    assert_eq!(bound_project.curved_project_key.as_deref(), Some("TES"));
    assert_eq!(bound_project.updated_at, "2023-11-14T22:13:30.000Z");
    assert_eq!(bound.committed_events.len(), 1);
    assert_eq!(
        bound.committed_events[0].event_type,
        EVENT_PROJECT_CURVED_BINDING_CHANGED
    );
    assert_eq!(
        bound.committed_events[0].payload.fields["curvedBaseUrl"],
        json!("https://tracker.example.com")
    );
    assert_eq!(
        bound.committed_events[0].payload.fields["curvedProjectKey"],
        json!("TES")
    );
    assert_eq!(
        bound.committed_events[0].refs.project_id.as_deref(),
        Some(target.id.as_str())
    );
    let listed = store.list_projects().expect("list projects");
    let stored = listed
        .iter()
        .find(|project| project.id == target.id)
        .expect("target listed");
    assert_eq!(
        stored.curved_base_url.as_deref(),
        Some("https://tracker.example.com")
    );

    // Rebinding replaces the previous values.
    let rebound = store
        .set_project_curved_binding(SetProjectCurvedBindingInput {
            command_id: "cmd-rebind".to_string(),
            payload_hash: "hash-rebind".to_string(),
            project_id: target.id.clone(),
            curved_base_url: "https://other.example.org:8443".to_string(),
            curved_project_key: "OPS".to_string(),
            created_at_ms: 1_700_000_015_000,
        })
        .expect("rebind");
    match &rebound.result {
        CommandResult::ProjectCurvedBindingChanged(project) => {
            assert_eq!(
                project.curved_base_url.as_deref(),
                Some("https://other.example.org:8443")
            );
            assert_eq!(project.curved_project_key.as_deref(), Some("OPS"));
        }
        other => panic!("unexpected result: {other:?}"),
    }

    // Invalid URLs and keys are refused atomically with nothing written.
    let events_before = store.events(&events_query()).expect("events").len();
    let invalid: [(String, String); 6] = [
        ("http://tracker.example.com".into(), "TES".into()),
        ("https://user@tracker.example.com".into(), "TES".into()),
        ("https://tracker.example.com/a/b".into(), "TES".into()),
        ("https://tracker.example.com".into(), "tes".into()),
        ("https://tracker.example.com".into(), "TOOLONGKEY1".into()),
        // Byte offset 8 lands inside a multi-byte character: the prefix cut
        // must refuse with a typed error instead of panicking.
        ("https:\u{1f600}".into(), "TES".into()),
    ];
    for (index, (base_url, project_key)) in invalid.into_iter().enumerate() {
        let command_id = format!("cmd-invalid-bind-{index}");
        let payload_hash = format!("hash-invalid-bind-{index}");
        let refused = store
            .set_project_curved_binding(SetProjectCurvedBindingInput {
                command_id: command_id.clone(),
                payload_hash: payload_hash.clone(),
                project_id: target.id.clone(),
                curved_base_url: base_url,
                curved_project_key: project_key,
                created_at_ms: 1_700_000_020_000,
            })
            .expect_err("invalid binding refused");
        assert!(
            matches!(refused, StoreError::InvalidInput(_)),
            "attempt {index}: {refused:?}"
        );
        assert!(
            store
                .lookup_command_receipt(&command_id, &payload_hash)
                .expect("receipt lookup")
                .is_none()
        );
    }
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before
    );

    // The personal Project refuses binding changes with the typed lock.
    let lock_bind = store
        .set_project_curved_binding(SetProjectCurvedBindingInput {
            command_id: "cmd-lock-bind".to_string(),
            payload_hash: "hash-lock-bind".to_string(),
            project_id: personal.id.clone(),
            curved_base_url: "https://tracker.example.com".to_string(),
            curved_project_key: "TES".to_string(),
            created_at_ms: 1_700_000_020_000,
        })
        .expect_err("personal set lock");
    match lock_bind {
        StoreError::PersonalProjectLocked { field } => assert_eq!(field, "curvedBinding"),
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(
        store
            .lookup_command_receipt("cmd-lock-bind", "hash-lock-bind")
            .expect("receipt lookup")
            .is_none()
    );
    let lock_clear = store
        .clear_project_curved_binding(ClearProjectCurvedBindingInput {
            command_id: "cmd-lock-clear".to_string(),
            payload_hash: "hash-lock-clear".to_string(),
            project_id: personal.id.clone(),
            created_at_ms: 1_700_000_020_000,
        })
        .expect_err("personal clear lock");
    match lock_clear {
        StoreError::PersonalProjectLocked { field } => assert_eq!(field, "curvedBinding"),
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(
        store
            .lookup_command_receipt("cmd-lock-clear", "hash-lock-clear")
            .expect("receipt lookup")
            .is_none()
    );
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before
    );

    // Clearing a bound project nulls both columns and emits a key-only
    // event without binding fields.
    let cleared = store
        .clear_project_curved_binding(ClearProjectCurvedBindingInput {
            command_id: "cmd-clear".to_string(),
            payload_hash: "hash-clear".to_string(),
            project_id: target.id.clone(),
            created_at_ms: 1_700_000_025_000,
        })
        .expect("clear binding");
    match &cleared.result {
        CommandResult::ProjectCurvedBindingChanged(project) => {
            assert_eq!(project.curved_base_url, None);
            assert_eq!(project.curved_project_key, None);
            assert_eq!(project.updated_at, "2023-11-14T22:13:45.000Z");
        }
        other => panic!("unexpected result: {other:?}"),
    }
    assert_eq!(cleared.committed_events.len(), 1);
    assert_eq!(
        cleared.committed_events[0].payload.fields["key"],
        json!("ACME")
    );
    assert!(
        !cleared.committed_events[0]
            .payload
            .fields
            .contains_key("curvedBaseUrl"),
        "a cleared binding event omits the base URL"
    );
    assert!(
        !cleared.committed_events[0]
            .payload
            .fields
            .contains_key("curvedProjectKey"),
        "a cleared binding event omits the project key"
    );

    // Clearing an unbound project is an idempotent success: the receipt
    // is stored and the result returned, but no event or row change
    // occurs (matching the cleared-role-override convention).
    let unbound_before = store
        .project_by_id(&target.id)
        .expect("read target")
        .expect("target row");
    let noop = store
        .clear_project_curved_binding(ClearProjectCurvedBindingInput {
            command_id: "cmd-clear-noop".to_string(),
            payload_hash: "hash-clear-noop".to_string(),
            project_id: target.id.clone(),
            created_at_ms: 1_700_000_030_000,
        })
        .expect("idempotent clear");
    match &noop.result {
        CommandResult::ProjectCurvedBindingChanged(project) => {
            assert_eq!(project.curved_base_url, None);
            assert_eq!(project.updated_at, unbound_before.updated_at);
        }
        other => panic!("unexpected result: {other:?}"),
    }
    assert!(noop.committed_events.is_empty());
    assert!(
        store
            .lookup_command_receipt("cmd-clear-noop", "hash-clear-noop")
            .expect("receipt lookup")
            .is_some()
    );
    let unchanged = store
        .project_by_id(&target.id)
        .expect("read target")
        .expect("target row");
    assert_eq!(unchanged.updated_at, unbound_before.updated_at);

    // An unknown project is NotFound.
    let missing = store
        .clear_project_curved_binding(ClearProjectCurvedBindingInput {
            command_id: "cmd-missing-clear".to_string(),
            payload_hash: "hash-missing-clear".to_string(),
            project_id: entity(88),
            created_at_ms: 1_700_000_030_000,
        })
        .expect_err("missing project");
    assert!(matches!(missing, StoreError::NotFound));
    store.close_clean().expect("close clean");
}

#[test]
fn list_show_and_snapshot_cover_projects_without_secrets() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let personal = seed_personal(&store, CREATED_AT_MS);
    let acme = create_acme(&store, "cmd-acme", "hash-acme", 1_700_000_001_000);

    // Listing orders by creation time then id.
    let listed = store.list_projects().expect("list projects");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, personal.id);
    assert_eq!(listed[1].id, acme.id);

    // Show resolves by id; an unknown id is None and an empty id is
    // refused.
    let shown = store
        .project_by_id(&acme.id)
        .expect("read project")
        .expect("project row");
    assert_eq!(shown, acme);
    assert!(
        store
            .project_by_id(&entity(99))
            .expect("read missing")
            .is_none()
    );
    let empty = store.project_by_id("").expect_err("empty project id");
    assert!(matches!(empty, StoreError::InvalidInput(_)));

    // The snapshot carries the Projects projection beside Cards and
    // Sessions; the projection exposes non-secret facts only.
    let snapshot = store.snapshot().expect("snapshot");
    assert_eq!(snapshot.projects.len(), 2);
    assert_eq!(
        snapshot.projects,
        vec![expected_snapshot(&personal), expected_snapshot(&acme)]
    );
    for project in &snapshot.projects {
        let value = serde_json::to_value(project).expect("serialize snapshot");
        let object = value.as_object().expect("snapshot object");
        for forbidden in ["token", "apiKey", "secret", "credential"] {
            assert!(
                !object.contains_key(forbidden),
                "snapshot leaked {forbidden}"
            );
        }
    }
    store.close_clean().expect("close clean");
}

#[test]
fn forced_event_failure_rolls_back_project_writes() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let admin = Connection::open(&db).expect("admin connection");
    admin
        .execute_batch(
            "PRAGMA busy_timeout = 5000;
             CREATE TRIGGER fail_project_created
             BEFORE INSERT ON events
             WHEN NEW.type = 'project_created'
             BEGIN
                 SELECT RAISE(ABORT, 'forced project_created failure');
             END;",
        )
        .expect("install failure trigger");

    // The seed rolls back completely: no row, no receipt (the seed has
    // none), no event.
    let seed_failed = store
        .ensure_personal_project(CREATED_AT_MS)
        .expect_err("forced seed failure");
    assert!(matches!(
        seed_failed,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));
    assert_eq!(count_rows(&db, "projects"), 0);
    assert!(store.events(&events_query()).expect("events").is_empty());

    // A failed create rolls the row and receipt back with the event.
    let create_failed = store
        .create_project(CreateProjectInput {
            command_id: "cmd-acme".to_string(),
            payload_hash: "hash-acme".to_string(),
            key: "ACME".to_string(),
            name: "Acme Operations".to_string(),
            autonomy: None,
            created_at_ms: UPDATED_AT_MS,
        })
        .expect_err("forced create failure");
    assert!(matches!(
        create_failed,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));
    assert_eq!(count_rows(&db, "projects"), 0);
    assert_eq!(count_rows(&db, "command_receipts"), 0);
    assert!(store.events(&events_query()).expect("events").is_empty());

    // After the trigger drops, the same commands commit cleanly.
    admin
        .execute_batch("DROP TRIGGER fail_project_created;")
        .expect("drop trigger");
    let seeded = store
        .ensure_personal_project(CREATED_AT_MS)
        .expect("seed after rollback");
    assert!(seeded.committed);
    let created = store
        .create_project(CreateProjectInput {
            command_id: "cmd-acme".to_string(),
            payload_hash: "hash-acme".to_string(),
            key: "ACME".to_string(),
            name: "Acme Operations".to_string(),
            autonomy: None,
            created_at_ms: UPDATED_AT_MS,
        })
        .expect("create after rollback");
    assert_eq!(created.committed_events.len(), 1);
    assert_eq!(count_rows(&db, "projects"), 2);
    assert_eq!(count_rows(&db, "command_receipts"), 1);
    store.close_clean().expect("close clean");
}
