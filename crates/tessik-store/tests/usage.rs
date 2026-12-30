use rusqlite::{Connection, params};
use serde_json::json;
use tempfile::tempdir;
use tessik_contract::{EVENT_USAGE_RECORDED, ModelRole, Provider, SessionUsage};
use tessik_core::RecordUsageInput;
use tessik_store::{EventsQuery, SUPPORTED_SCHEMA_VERSION, Store, StoreError};

const USAGE_EVENT_COLUMNS: &[&str] = &[
    "id",
    "session_id",
    "message_id",
    "project_id",
    "task_id",
    "drone_id",
    "role",
    "purpose",
    "provider",
    "model_id",
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "total_tokens",
    "reasoning_tokens",
    "context_tokens",
    "cost_input_usd",
    "cost_output_usd",
    "cost_cache_read_usd",
    "cost_cache_write_usd",
    "cost_total_usd",
    "created_at",
];

// One reserved usage_events row written directly through a raw connection;
// named fields keep each schema assertion self-describing at its call site.
struct UsageRow<'a> {
    id: &'a str,
    session_id: Option<&'a str>,
    message_id: Option<&'a str>,
    role: &'a str,
    purpose: Option<&'a str>,
    provider: &'a str,
    input_tokens: i64,
    reasoning_tokens: Option<i64>,
    cost_total_usd: Option<f64>,
    created_at: i64,
}

fn insert_usage_row(conn: &Connection, row: UsageRow<'_>) -> Result<usize, rusqlite::Error> {
    conn.execute(
        "INSERT INTO usage_events (id, session_id, message_id, role, purpose, provider, \
         model_id, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, \
         total_tokens, reasoning_tokens, context_tokens, cost_input_usd, cost_output_usd, \
         cost_cache_read_usd, cost_cache_write_usd, cost_total_usd, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'fixture-model', ?7, 0, 0, 0, 0, ?8, NULL, \
         NULL, NULL, NULL, NULL, ?9, ?10)",
        params![
            row.id,
            row.session_id,
            row.message_id,
            row.role,
            row.purpose,
            row.provider,
            row.input_tokens,
            row.reasoning_tokens,
            row.cost_total_usd,
            row.created_at,
        ],
    )
}

#[test]
fn migration_creates_usage_events_table_checks_indexes_and_schema_absence() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    store.close_clean().expect("close clean");

    assert_eq!(SUPPORTED_SCHEMA_VERSION, 11);

    let conn = Connection::open(&db).expect("direct open");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));

    let mut stmt = conn
        .prepare("PRAGMA table_info(usage_events)")
        .expect("table info");
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get(1))
        .expect("columns")
        .collect::<Result<_, _>>()
        .expect("column names");
    assert_eq!(columns, USAGE_EVENT_COLUMNS);

    // Absent-value columns must be nullable so NULL stays distinct from a
    // measured zero (ADR 0005).
    let mut notnull_stmt = conn
        .prepare("PRAGMA table_info(usage_events)")
        .expect("notnull table info");
    let notnull: Vec<(String, i64)> = notnull_stmt
        .query_map([], |row| Ok((row.get(1)?, row.get(3)?)))
        .expect("notnull rows")
        .collect::<Result<_, _>>()
        .expect("notnull values");
    for column in [
        "session_id",
        "message_id",
        "project_id",
        "task_id",
        "drone_id",
        "purpose",
        "reasoning_tokens",
        "context_tokens",
        "cost_input_usd",
        "cost_output_usd",
        "cost_cache_read_usd",
        "cost_cache_write_usd",
        "cost_total_usd",
    ] {
        let entry = notnull
            .iter()
            .find(|(name, _)| name == column)
            .unwrap_or_else(|| panic!("missing column {column}"));
        assert_eq!(entry.1, 0, "column {column} must be nullable");
    }
    for column in [
        "id",
        "role",
        "provider",
        "model_id",
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
        "total_tokens",
        "created_at",
    ] {
        let entry = notnull
            .iter()
            .find(|(name, _)| name == column)
            .unwrap_or_else(|| panic!("missing column {column}"));
        assert_eq!(entry.1, 1, "column {column} must be NOT NULL");
    }

    // The persisted schema text must not reference local_jev anywhere; the
    // hub key-absence sweep rejects any occurrence inside hub.db bytes, and
    // provider validation lives at the typed Rust boundary instead.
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
    let db_bytes = std::fs::read(&db).expect("read database bytes");
    assert!(
        !db_bytes.windows(9).any(|window| window == b"local_jev"),
        "database bytes leaked local_jev"
    );

    // The one-row-per-message index is partial and unique over OMP rows.
    let index_sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'index' \
             AND name = 'idx_usage_events_session_message'",
            [],
            |row| row.get(0),
        )
        .expect("partial index sql");
    assert!(index_sql.contains("UNIQUE"), "index sql: {index_sql}");
    assert!(
        index_sql.contains("WHERE session_id IS NOT NULL AND message_id IS NOT NULL"),
        "index sql: {index_sql}"
    );

    // usage_events references other ledgers by plain ids, matching events.
    let fk_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_foreign_key_list('usage_events')",
            [],
            |row| row.get(0),
        )
        .expect("foreign keys");
    assert_eq!(fk_count, 0);

    // A valid OMP row inserts.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u1",
                session_id: Some("s1"),
                message_id: Some("m1"),
                role: "drone",
                purpose: None,
                provider: "deepseek",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 100,
            },
        )
        .is_ok()
    );
    // Duplicate (session_id, message_id) is refused.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u2",
                session_id: Some("s1"),
                message_id: Some("m1"),
                role: "drone",
                purpose: None,
                provider: "deepseek",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 101,
            },
        )
        .is_err(),
        "duplicate message-end row must be refused"
    );
    // Another message in the same Session, and the same message in another
    // Session, may each have one row.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u3",
                session_id: Some("s1"),
                message_id: Some("m2"),
                role: "drone",
                purpose: None,
                provider: "deepseek",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 102,
            },
        )
        .is_ok()
    );
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u4",
                session_id: Some("s2"),
                message_id: Some("m1"),
                role: "mind",
                purpose: None,
                provider: "zai",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 103,
            },
        )
        .is_ok()
    );
    // Half-set Session/message pairs violate the both-or-neither check.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u5",
                session_id: Some("s2"),
                message_id: None,
                role: "mind",
                purpose: None,
                provider: "zai",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 104,
            },
        )
        .is_err(),
        "session-only row must be refused"
    );
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u6",
                session_id: None,
                message_id: Some("m2"),
                role: "mind",
                purpose: None,
                provider: "zai",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 105,
            },
        )
        .is_err(),
        "message-only row must be refused"
    );
    // Reserved Sub-Mind rows keep both references NULL and are never
    // deduplicated against each other.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u7",
                session_id: None,
                message_id: None,
                role: "sub_mind",
                purpose: Some("classify"),
                provider: "local_jev",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 106,
            },
        )
        .is_ok()
    );
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u8",
                session_id: None,
                message_id: None,
                role: "sub_mind",
                purpose: Some("classify"),
                provider: "local_jev",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 107,
            },
        )
        .is_ok(),
        "multiple NULL/NULL rows must be allowed"
    );
    // Chat roles require both Session and message references: a NULL/NULL
    // chat row is refused even though the pair is equal.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u17",
                session_id: None,
                message_id: None,
                role: "mind",
                purpose: None,
                provider: "deepseek",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 115,
            },
        )
        .is_err(),
        "chat role without Session/message references must be refused"
    );
    // Reserved Sub-Mind rows require both references NULL.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u18",
                session_id: Some("s4"),
                message_id: Some("m11"),
                role: "sub_mind",
                purpose: None,
                provider: "local_jev",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 116,
            },
        )
        .is_err(),
        "sub_mind row with Session references must be refused"
    );

    // Role CHECK spans the full model-role vocabulary; an unknown role fails.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u9",
                session_id: Some("s3"),
                message_id: Some("m3"),
                role: "bogus",
                purpose: None,
                provider: "deepseek",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 108,
            },
        )
        .is_err()
    );
    // purpose is reserved for sub_mind rows.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u10",
                session_id: Some("s3"),
                message_id: Some("m4"),
                role: "drone",
                purpose: Some("classify"),
                provider: "deepseek",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 109,
            },
        )
        .is_err(),
        "purpose on an OMP row must be refused"
    );
    // The provider CHECK closes chat roles to deepseek/zai and accepts the
    // reserved Sub-Mind shape with any non-empty provider; the typed Rust
    // boundary validates the full provider enum.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u11",
                session_id: Some("s3"),
                message_id: Some("m5"),
                role: "drone",
                purpose: None,
                provider: "",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 110,
            },
        )
        .is_err(),
        "empty provider must be refused"
    );

    // Chat roles are closed to the chat provider set: any other provider
    // literal is refused even on a well-shaped row.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u19",
                session_id: Some("s3"),
                message_id: Some("m12"),
                role: "drone",
                purpose: None,
                provider: "openai",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 117,
            },
        )
        .is_err(),
        "chat role with a non-chat provider must be refused"
    );
    // Reserved Sub-Mind rows still require a non-empty provider.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u20",
                session_id: None,
                message_id: None,
                role: "sub_mind",
                purpose: Some("classify"),
                provider: "",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 118,
            },
        )
        .is_err(),
        "reserved Sub-Mind row with empty provider must be refused"
    );
    // Token counts and timestamps cannot go negative.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u12",
                session_id: Some("s3"),
                message_id: Some("m6"),
                role: "drone",
                purpose: None,
                provider: "deepseek",
                input_tokens: -1,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: 111,
            },
        )
        .is_err()
    );
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u13",
                session_id: Some("s3"),
                message_id: Some("m7"),
                role: "drone",
                purpose: None,
                provider: "deepseek",
                input_tokens: 10,
                reasoning_tokens: Some(-1),
                cost_total_usd: None,
                created_at: 112,
            },
        )
        .is_err()
    );
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u14",
                session_id: Some("s3"),
                message_id: Some("m8"),
                role: "drone",
                purpose: None,
                provider: "deepseek",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: Some(-0.5),
                created_at: 113,
            },
        )
        .is_err()
    );
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u15",
                session_id: Some("s3"),
                message_id: Some("m9"),
                role: "drone",
                purpose: None,
                provider: "deepseek",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: None,
                created_at: -1,
            },
        )
        .is_err()
    );
    // Measured zero costs stay zero, distinct from absent NULL.
    assert!(
        insert_usage_row(
            &conn,
            UsageRow {
                id: "u16",
                session_id: Some("s3"),
                message_id: Some("m10"),
                role: "drone",
                purpose: None,
                provider: "deepseek",
                input_tokens: 10,
                reasoning_tokens: None,
                cost_total_usd: Some(0.0),
                created_at: 114,
            },
        )
        .is_ok()
    );
}
const CREATED_AT_MS: i64 = 1_700_000_000_000;

fn events_query() -> EventsQuery {
    EventsQuery {
        limit: 100,
        ..EventsQuery::default()
    }
}

fn full_usage() -> SessionUsage {
    serde_json::from_value(json!({
        "inputTokens": 1200,
        "outputTokens": 340,
        "cacheReadTokens": 100,
        "cacheWriteTokens": 50,
        "totalTokens": 1690,
        "reasoningTokens": 80,
        "contextTokens": 2048,
        "costInputUsd": 0.0012,
        "costOutputUsd": 0.0034,
        "costCacheReadUsd": 0.0001,
        "costCacheWriteUsd": 0.0002,
        "costTotalUsd": 0.0049,
    }))
    .expect("usage literal must decode")
}

fn measured_zero_no_costs_usage() -> SessionUsage {
    serde_json::from_value(json!({
        "inputTokens": 100,
        "outputTokens": 25,
        "cacheReadTokens": 0,
        "cacheWriteTokens": 0,
        "totalTokens": 125,
    }))
    .expect("usage literal must decode")
}

fn omp_record_input(usage: SessionUsage) -> RecordUsageInput {
    RecordUsageInput {
        session_id: Some("018f0000-0000-7000-8000-000000000001".to_string()),
        message_id: Some("018f0000-0000-7000-8000-000000000002".to_string()),
        project_id: Some("018f0000-0000-7000-8000-000000000003".to_string()),
        task_id: Some("018f0000-0000-7000-8000-000000000004".to_string()),
        drone_id: Some("018f0000-0000-7000-8000-000000000005".to_string()),
        role: ModelRole::Drone,
        purpose: None,
        provider: Provider::Deepseek,
        model_id: "deepseek-v4-flash".to_string(),
        usage,
        created_at_ms: CREATED_AT_MS,
    }
}

fn sub_mind_record_input(purpose: Option<&str>) -> RecordUsageInput {
    RecordUsageInput {
        session_id: None,
        message_id: None,
        project_id: None,
        task_id: None,
        drone_id: None,
        role: ModelRole::SubMind,
        purpose: purpose.map(str::to_string),
        provider: Provider::LocalJev,
        model_id: "jev-1.14".to_string(),
        usage: measured_zero_no_costs_usage(),
        created_at_ms: CREATED_AT_MS,
    }
}

fn count_rows(db: &std::path::Path) -> i64 {
    let conn = Connection::open(db).expect("direct open");
    conn.query_row("SELECT COUNT(*) FROM usage_events", [], |row| row.get(0))
        .expect("usage row count")
}

// Named projection of the stored usage bytes, read back after commit so
// NULL-versus-zero stays distinguishable in assertions.
struct StoredUsageRow {
    session_id: Option<String>,
    message_id: Option<String>,
    purpose: Option<String>,
    reasoning_tokens: Option<i64>,
    context_tokens: Option<i64>,
    cost_total_usd: Option<f64>,
    cache_read_tokens: i64,
    role: String,
    provider: String,
    model_id: Option<String>,
    created_at: i64,
}

#[test]
fn record_usage_commits_row_and_event_with_attribution_and_preserves_null_vs_zero() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let outcome = store
        .record_usage(omp_record_input(measured_zero_no_costs_usage()))
        .expect("record usage");
    assert!(outcome.committed);
    assert_eq!(outcome.committed_events.len(), 1);

    let event = &outcome.committed_events[0];
    assert_eq!(event.event_type, EVENT_USAGE_RECORDED);
    assert_eq!(event.created_at_ms, CREATED_AT_MS);
    assert_eq!(
        event.refs.session_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000001")
    );
    assert_eq!(
        event.refs.project_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000003")
    );
    assert_eq!(
        event.refs.task_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000004")
    );
    assert_eq!(
        event.refs.drone_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000005")
    );
    assert_eq!(event.refs.card_id, None);

    // The compact event carries attribution and measured facts only; absent
    // values stay absent and measured zeros stay zero.
    assert_eq!(event.payload.fields["usageId"], json!(outcome.usage.id));
    assert_eq!(event.payload.fields["role"], json!("drone"));
    assert_eq!(event.payload.fields["provider"], json!("deepseek"));
    assert_eq!(event.payload.fields["modelId"], json!("deepseek-v4-flash"));
    assert_eq!(
        event.payload.fields["messageId"],
        json!("018f0000-0000-7000-8000-000000000002")
    );
    // OMP rows never carry a Sub-Mind purpose.
    assert!(!event.payload.fields.contains_key("purpose"));
    assert_eq!(event.payload.fields["inputTokens"], json!(100));
    assert_eq!(event.payload.fields["outputTokens"], json!(25));
    assert_eq!(event.payload.fields["cacheReadTokens"], json!(0));
    assert_eq!(event.payload.fields["cacheWriteTokens"], json!(0));
    assert_eq!(event.payload.fields["totalTokens"], json!(125));
    assert!(!event.payload.fields.contains_key("reasoningTokens"));
    assert!(!event.payload.fields.contains_key("contextTokens"));
    assert!(!event.payload.fields.contains_key("costInputUsd"));
    assert!(!event.payload.fields.contains_key("costTotalUsd"));

    // The returned row carries the same attribution.
    assert_eq!(outcome.usage.role, ModelRole::Drone);
    assert_eq!(outcome.usage.provider, Provider::Deepseek);
    assert_eq!(outcome.usage.model_id, "deepseek-v4-flash");
    assert_eq!(
        outcome.usage.session_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000001")
    );
    assert_eq!(
        outcome.usage.message_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000002")
    );
    assert_eq!(outcome.usage.purpose, None);
    assert_eq!(outcome.usage.input_tokens, 100);
    assert_eq!(outcome.usage.reasoning_tokens, None);
    assert_eq!(outcome.usage.cost_total_usd, None);
    assert_eq!(outcome.usage.created_at_ms, CREATED_AT_MS);

    // Stored bytes keep NULL distinct from a measured zero.
    let conn = Connection::open(&db).expect("direct open");
    let stored = conn
        .query_row(
            "SELECT session_id, message_id, purpose, reasoning_tokens, context_tokens, \
             cost_total_usd, cache_read_tokens, role, provider, model_id, created_at \
             FROM usage_events WHERE id = ?1",
            params![&outcome.usage.id],
            |row| {
                Ok(StoredUsageRow {
                    session_id: row.get(0)?,
                    message_id: row.get(1)?,
                    purpose: row.get(2)?,
                    reasoning_tokens: row.get(3)?,
                    context_tokens: row.get(4)?,
                    cost_total_usd: row.get(5)?,
                    cache_read_tokens: row.get(6)?,
                    role: row.get(7)?,
                    provider: row.get(8)?,
                    model_id: row.get(9)?,
                    created_at: row.get(10)?,
                })
            },
        )
        .expect("stored row");
    assert_eq!(
        stored.session_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000001")
    );
    assert_eq!(
        stored.message_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000002")
    );
    assert_eq!(stored.purpose, None);
    assert_eq!(stored.reasoning_tokens, None, "absent reasoning stays NULL");
    assert_eq!(stored.context_tokens, None, "absent context stays NULL");
    assert_eq!(stored.cost_total_usd, None, "absent cost stays NULL");
    assert_eq!(stored.cache_read_tokens, 0, "measured zero stays zero");
    assert_eq!(stored.role, "drone");
    assert_eq!(stored.provider, "deepseek");
    assert_eq!(stored.model_id.as_deref(), Some("deepseek-v4-flash"));
    assert_eq!(stored.created_at, CREATED_AT_MS);

    assert_eq!(store.events(&events_query()).expect("events").len(), 1);
    assert_eq!(count_rows(&db), 1);
}

#[test]
fn duplicate_message_end_returns_existing_row_without_new_event() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let first = store
        .record_usage(omp_record_input(measured_zero_no_costs_usage()))
        .expect("first record");
    assert!(first.committed);
    assert_eq!(first.committed_events.len(), 1);

    // A replayed message-end observation for the same message is idempotent:
    // it returns the existing row and commits no new event, even with
    // different measured values.
    let replay = store
        .record_usage(omp_record_input(full_usage()))
        .expect("replay record");
    assert!(!replay.committed);
    assert!(replay.committed_events.is_empty());
    assert_eq!(replay.usage, first.usage);

    assert_eq!(count_rows(&db), 1);
    assert_eq!(store.events(&events_query()).expect("events").len(), 1);

    // A different message in the same Session records separately.
    let mut second_input = omp_record_input(measured_zero_no_costs_usage());
    second_input.message_id = Some("018f0000-0000-7000-8000-000000000006".to_string());
    let second = store
        .record_usage(second_input)
        .expect("second message record");
    assert!(second.committed);
    assert_ne!(second.usage.id, first.usage.id);
    assert_eq!(count_rows(&db), 2);
    assert_eq!(store.events(&events_query()).expect("events").len(), 2);
}

#[test]
fn forced_event_failure_rolls_back_usage_row() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let admin = Connection::open(&db).expect("admin connection");
    admin
        .execute_batch(
            "PRAGMA busy_timeout = 5000;
             CREATE TRIGGER fail_usage_recorded_event
             BEFORE INSERT ON events
             WHEN NEW.type = 'usage_recorded'
             BEGIN
                 SELECT RAISE(ABORT, 'forced usage recorded failure');
             END;",
        )
        .expect("install failure trigger");

    let failed = store
        .record_usage(omp_record_input(measured_zero_no_costs_usage()))
        .expect_err("forced event failure");
    assert!(matches!(
        failed,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));

    // The row and the event commit together: a failed event insert rolls the
    // row back.
    assert_eq!(count_rows(&db), 0);
    assert!(store.events(&events_query()).expect("events").is_empty());

    admin
        .execute_batch("DROP TRIGGER fail_usage_recorded_event;")
        .expect("drop trigger");
    let committed = store
        .record_usage(omp_record_input(measured_zero_no_costs_usage()))
        .expect("record after rollback");
    assert!(committed.committed);
    assert_eq!(committed.committed_events[0].seq, 1);
    assert_eq!(count_rows(&db), 1);
}

#[test]
fn reserved_sub_mind_shape_records_without_session_dedup() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    // V1 emits no Sub-Mind usage rows, but the ledger shape is reserved:
    // both references NULL, local_jev provider at the Rust boundary, and an
    // optional typed-question purpose. Repeated calls are never deduplicated.
    let first = store
        .record_usage(sub_mind_record_input(Some("classify_dispatch")))
        .expect("sub-mind record");
    assert!(first.committed);
    let second = store
        .record_usage(sub_mind_record_input(None))
        .expect("second sub-mind record");
    assert!(second.committed);
    assert_ne!(first.usage.id, second.usage.id);

    assert_eq!(count_rows(&db), 2);
    assert_eq!(store.events(&events_query()).expect("events").len(), 2);

    assert_eq!(first.usage.session_id, None);
    assert_eq!(first.usage.message_id, None);
    assert_eq!(first.usage.role, ModelRole::SubMind);
    assert_eq!(first.usage.provider, Provider::LocalJev);
    assert_eq!(first.usage.purpose.as_deref(), Some("classify_dispatch"));
    assert_eq!(second.usage.purpose, None);

    let event = &first.committed_events[0];
    assert_eq!(event.refs.session_id, None);
    assert_eq!(event.payload.fields["role"], json!("sub_mind"));
    assert_eq!(event.payload.fields["provider"], json!("local_jev"));
    assert!(!event.payload.fields.contains_key("messageId"));
    // The compact event projects the row's Sub-Mind purpose; a row recorded
    // without purpose emits no purpose key.
    assert_eq!(event.payload.fields["purpose"], json!("classify_dispatch"));
    assert!(
        !second.committed_events[0]
            .payload
            .fields
            .contains_key("purpose")
    );
}

#[test]
fn record_usage_validates_inputs_before_writing() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let mut cases: Vec<(&str, RecordUsageInput)> = Vec::new();

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.message_id = None;
    cases.push(("missing message id", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.session_id = None;
    cases.push(("missing session id", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.session_id = Some(String::new());
    cases.push(("empty session id", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.message_id = Some("bad\nmessage".to_string());
    cases.push(("control message id", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.task_id = Some(String::new());
    cases.push(("empty task id", input));

    let mut input = sub_mind_record_input(Some("classify_dispatch"));
    input.session_id = Some("018f0000-0000-7000-8000-000000000001".to_string());
    input.message_id = Some("018f0000-0000-7000-8000-000000000002".to_string());
    cases.push(("sub-mind with session reference", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.session_id = None;
    input.message_id = None;
    cases.push(("OMP role without session reference", input));

    let mut input = sub_mind_record_input(None);
    input.provider = Provider::Deepseek;
    cases.push(("sub-mind with chat provider", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.provider = Provider::LocalJev;
    cases.push(("chat role with Sub-Mind provider", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.purpose = Some("classify_dispatch".to_string());
    cases.push(("purpose on OMP row", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.model_id = String::new();
    cases.push(("empty model id", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.model_id = "deepseek v4".to_string();
    cases.push(("spaced model id", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.usage.cost_total_usd = Some(-0.01);
    cases.push(("negative cost", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.usage.cost_input_usd = Some(f64::NAN);
    cases.push(("non-finite cost", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.created_at_ms = -1;
    cases.push(("negative timestamp", input));

    let mut input = omp_record_input(measured_zero_no_costs_usage());
    input.created_at_ms = i64::MAX;
    cases.push(("out-of-range timestamp", input));

    for (label, input) in cases {
        let error = store.record_usage(input).expect_err(label);
        assert!(
            matches!(error, StoreError::InvalidInput(_)),
            "{label} must refuse as InvalidInput, got {error:?}"
        );
    }

    assert_eq!(count_rows(&db), 0);
    assert!(store.events(&events_query()).expect("events").is_empty());
}

#[test]
fn usage_record_by_message_reads_committed_row_with_all_fields() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let recorded = store
        .record_usage(omp_record_input(full_usage()))
        .expect("record usage");
    assert!(recorded.committed);

    let read = store
        .usage_record_by_message(
            "018f0000-0000-7000-8000-000000000001",
            "018f0000-0000-7000-8000-000000000002",
        )
        .expect("read by message");
    let read = read.expect("committed row must read back");

    // Every persisted field round-trips, including the store-generated row
    // id and the caller's attribution.
    assert_eq!(read, recorded.usage);
    assert_eq!(
        read.session_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000001")
    );
    assert_eq!(
        read.message_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000002")
    );
    assert_eq!(
        read.project_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000003")
    );
    assert_eq!(
        read.task_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000004")
    );
    assert_eq!(
        read.drone_id.as_deref(),
        Some("018f0000-0000-7000-8000-000000000005")
    );
    assert_eq!(read.role, ModelRole::Drone);
    assert_eq!(read.purpose, None);
    assert_eq!(read.provider, Provider::Deepseek);
    assert_eq!(read.model_id, "deepseek-v4-flash");
    assert_eq!(read.input_tokens, 1200);
    assert_eq!(read.output_tokens, 340);
    assert_eq!(read.cache_read_tokens, 100);
    assert_eq!(read.cache_write_tokens, 50);
    assert_eq!(read.total_tokens, 1690);
    assert_eq!(read.reasoning_tokens, Some(80));
    assert_eq!(read.context_tokens, Some(2048));
    assert_eq!(read.cost_input_usd, Some(0.0012));
    assert_eq!(read.cost_output_usd, Some(0.0034));
    assert_eq!(read.cost_cache_read_usd, Some(0.0001));
    assert_eq!(read.cost_cache_write_usd, Some(0.0002));
    assert_eq!(read.cost_total_usd, Some(0.0049));
    assert_eq!(read.created_at_ms, CREATED_AT_MS);

    // The read seam never mutates state or emits events.
    assert_eq!(count_rows(&db), 1);
    assert_eq!(store.events(&events_query()).expect("events").len(), 1);
}

#[test]
fn usage_record_by_message_preserves_null_and_measured_zero_distinction() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let zero = store
        .record_usage(omp_record_input(measured_zero_no_costs_usage()))
        .expect("record zero row");
    assert!(zero.committed);
    let mut full_input = omp_record_input(full_usage());
    full_input.message_id = Some("018f0000-0000-7000-8000-000000000007".to_string());
    let full = store.record_usage(full_input).expect("record full row");
    assert!(full.committed);

    // The measured-zero row keeps its zeros as zeros and its absent
    // reasoning, context, and cost values as NULL.
    let read_zero = store
        .usage_record_by_message(
            "018f0000-0000-7000-8000-000000000001",
            "018f0000-0000-7000-8000-000000000002",
        )
        .expect("read zero row")
        .expect("zero row must read back");
    assert_eq!(read_zero.input_tokens, 100);
    assert_eq!(read_zero.output_tokens, 25);
    assert_eq!(read_zero.cache_read_tokens, 0, "measured zero stays zero");
    assert_eq!(read_zero.cache_write_tokens, 0, "measured zero stays zero");
    assert_eq!(read_zero.total_tokens, 125);
    assert_eq!(
        read_zero.reasoning_tokens, None,
        "absent reasoning stays NULL"
    );
    assert_eq!(read_zero.context_tokens, None, "absent context stays NULL");
    assert_eq!(read_zero.cost_input_usd, None, "absent cost stays NULL");
    assert_eq!(read_zero.cost_output_usd, None, "absent cost stays NULL");
    assert_eq!(
        read_zero.cost_cache_read_usd, None,
        "absent cost stays NULL"
    );
    assert_eq!(
        read_zero.cost_cache_write_usd, None,
        "absent cost stays NULL"
    );
    assert_eq!(read_zero.cost_total_usd, None, "absent cost stays NULL");
    assert_eq!(read_zero.created_at_ms, CREATED_AT_MS);

    // The fully reported row read through the same seam keeps every
    // optional value, so NULL and a reported value never collapse.
    let read_full = store
        .usage_record_by_message(
            "018f0000-0000-7000-8000-000000000001",
            "018f0000-0000-7000-8000-000000000007",
        )
        .expect("read full row")
        .expect("full row must read back");
    assert_eq!(read_full.reasoning_tokens, Some(80));
    assert_eq!(read_full.context_tokens, Some(2048));
    assert_eq!(read_full.cost_input_usd, Some(0.0012));
    assert_eq!(read_full.cost_output_usd, Some(0.0034));
    assert_eq!(read_full.cost_cache_read_usd, Some(0.0001));
    assert_eq!(read_full.cost_cache_write_usd, Some(0.0002));
    assert_eq!(read_full.cost_total_usd, Some(0.0049));
    assert_eq!(read_full.cache_read_tokens, 100);
}

#[test]
fn usage_record_by_message_returns_none_for_absent_message() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    // An empty ledger reads back as absent.
    assert!(
        store
            .usage_record_by_message(
                "018f0000-0000-7000-8000-000000000001",
                "018f0000-0000-7000-8000-000000000002",
            )
            .expect("read absent row")
            .is_none()
    );

    let recorded = store
        .record_usage(omp_record_input(measured_zero_no_costs_usage()))
        .expect("record usage");
    assert!(recorded.committed);

    // The recorded key reads back; an unrecorded message in the same
    // Session reads back as absent.
    assert!(
        store
            .usage_record_by_message(
                "018f0000-0000-7000-8000-000000000001",
                "018f0000-0000-7000-8000-000000000002",
            )
            .expect("read recorded row")
            .is_some()
    );
    assert!(
        store
            .usage_record_by_message(
                "018f0000-0000-7000-8000-000000000001",
                "018f0000-0000-7000-8000-000000000008",
            )
            .expect("read unknown message")
            .is_none()
    );

    assert_eq!(count_rows(&db), 1);
    assert_eq!(store.events(&events_query()).expect("events").len(), 1);
}

#[test]
fn usage_record_by_message_returns_none_for_wrong_session_or_message() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let recorded = store
        .record_usage(omp_record_input(measured_zero_no_costs_usage()))
        .expect("record usage");
    assert!(recorded.committed);

    // A row keyed to one (session, message) pair never answers for a
    // different Session, a different message, or an unrelated pair.
    assert!(
        store
            .usage_record_by_message(
                "018f0000-0000-7000-8000-000000000009",
                "018f0000-0000-7000-8000-000000000002",
            )
            .expect("read other session")
            .is_none()
    );
    assert!(
        store
            .usage_record_by_message(
                "018f0000-0000-7000-8000-000000000001",
                "018f0000-0000-7000-8000-000000000008",
            )
            .expect("read other message")
            .is_none()
    );
    assert!(
        store
            .usage_record_by_message(
                "018f0000-0000-7000-8000-000000000009",
                "018f0000-0000-7000-8000-000000000008",
            )
            .expect("read unrelated pair")
            .is_none()
    );

    assert_eq!(count_rows(&db), 1);
    assert_eq!(store.events(&events_query()).expect("events").len(), 1);
}

#[test]
fn usage_record_by_message_refuses_malformed_session_or_message_ids() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let recorded = store
        .record_usage(omp_record_input(measured_zero_no_costs_usage()))
        .expect("record usage");
    assert!(recorded.committed);

    // Malformed references are refused through the domain reference rule
    // instead of silently reading back as absent.
    let cases: [(&str, &str, &str); 4] = [
        (
            "empty session id",
            "",
            "018f0000-0000-7000-8000-000000000002",
        ),
        (
            "control-character session id",
            "bad\u{7}session",
            "018f0000-0000-7000-8000-000000000002",
        ),
        (
            "empty message id",
            "018f0000-0000-7000-8000-000000000001",
            "",
        ),
        (
            "control-character message id",
            "018f0000-0000-7000-8000-000000000001",
            "bad\nmessage",
        ),
    ];
    for (label, session_id, message_id) in cases {
        let error = store
            .usage_record_by_message(session_id, message_id)
            .expect_err(label);
        assert!(
            matches!(error, StoreError::InvalidInput(_)),
            "{label} must refuse as InvalidInput, got {error:?}"
        );
    }

    // The refusals wrote nothing: the committed row and its single event
    // survive untouched and no new row or event appeared.
    assert_eq!(count_rows(&db), 1);
    assert_eq!(store.events(&events_query()).expect("events").len(), 1);
}
