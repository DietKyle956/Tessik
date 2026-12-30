use rusqlite::{Connection, params};
use tempfile::tempdir;
use tessik_contract::{
    ActorKind, AutonomyLevel, CommandResult, EVENT_PROJECT_DEFAULT_REPO_CHANGED,
    EVENT_REPOSITORY_CREATED, EVENT_REPOSITORY_REMOVED, EVENT_REPOSITORY_UPDATED, ErrorCode,
    EventActor, EventPayload, EventRefs, Project, ProjectDefaultRepoChangedPayload, ProjectKind,
    RepoCheck, Repository, RepositoryCreatedPayload, RepositoryKind, RepositoryRemovedPayload,
    RepositorySummary, RepositoryUpdatedPayload,
};
use tessik_store::{
    CreateProjectInput, CreateRepositoryInput, EventsQuery, NewEvent, RemoveRepositoryInput,
    SUPPORTED_SCHEMA_VERSION, SetProjectDefaultRepoInput, Store, StoreError, UpdateRepositoryInput,
};

const CREATED_AT_MS: i64 = 1_700_000_000_000;
const UPDATED_AT_MS: i64 = 1_700_000_005_000;
const UPDATED_AT_RFC3339: &str = "2023-11-14T22:13:25.000Z";
const LATER_AT_MS: i64 = 1_700_000_010_000;
// `Path::is_absolute` requires a drive prefix on Windows and a leading slash
// on Unix, so valid local-path fixtures must be absolute on every platform.
#[cfg(windows)]
const LOCAL_PATH: &str = r"C:\citizen\projects\acme-app";
#[cfg(not(windows))]
const LOCAL_PATH: &str = "/home/citizen/projects/acme-app";

const REPOSITORY_COLUMNS: &[&str] = &[
    "id",
    "project_id",
    "name",
    "kind",
    "github_slug",
    "github_remote_url",
    "local_path",
    "integration_branch",
    "release_branch",
    "created_at",
    "updated_at",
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

fn new_event(event_type: &str, created_at_ms: i64, refs: EventRefs) -> NewEvent {
    NewEvent {
        event_type: event_type.to_string(),
        actor: EventActor {
            kind: ActorKind::Host,
        },
        created_at_ms,
        refs,
        payload: EventPayload::default(),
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

fn seed_personal(store: &Store, created_at_ms: i64) -> Project {
    store
        .ensure_personal_project(created_at_ms)
        .expect("seed personal project")
        .project
}

fn create_project(
    store: &Store,
    command_id: &str,
    key: &str,
    name: &str,
    created_at_ms: i64,
) -> Project {
    let outcome = store
        .create_project(CreateProjectInput {
            command_id: command_id.to_string(),
            payload_hash: format!("hash-{command_id}"),
            key: key.to_string(),
            name: name.to_string(),
            autonomy: None,
            created_at_ms,
        })
        .expect("create project");
    match outcome.result {
        CommandResult::ProjectCreated(project) => project,
        other => panic!("unexpected result: {other:?}"),
    }
}

fn local_repository_input(
    repo_id: &str,
    command_id: &str,
    project_id: &str,
    name: &str,
    created_at_ms: i64,
) -> CreateRepositoryInput {
    CreateRepositoryInput {
        command_id: command_id.to_string(),
        payload_hash: format!("hash-{command_id}"),
        project_id: project_id.to_string(),
        id: repo_id.to_string(),
        name: name.to_string(),
        kind: RepositoryKind::Local,
        github_slug: None,
        github_remote_url: None,
        local_path: Some(LOCAL_PATH.to_string()),
        integration_branch: None,
        release_branch: None,
        checks: None,
        github_required_checks: None,
        risky_paths: None,
        created_at_ms,
    }
}

fn repository_from_created(outcome: &tessik_store::CommandOutcome) -> Repository {
    match &outcome.result {
        CommandResult::RepositoryCreated(repository) => repository.clone(),
        other => panic!("unexpected result: {other:?}"),
    }
}

fn create_local_repository(
    store: &Store,
    repo_id: &str,
    command_id: &str,
    project_id: &str,
    name: &str,
    created_at_ms: i64,
) -> Repository {
    let outcome = store
        .create_repository(local_repository_input(
            repo_id,
            command_id,
            project_id,
            name,
            created_at_ms,
        ))
        .expect("create repository");
    repository_from_created(&outcome)
}

fn set_default_repository(
    store: &Store,
    command_id: &str,
    project_id: &str,
    repo_id: Option<&str>,
    created_at_ms: i64,
) -> Project {
    let outcome = store
        .set_project_default_repo(SetProjectDefaultRepoInput {
            command_id: command_id.to_string(),
            payload_hash: format!("hash-{command_id}"),
            project_id: project_id.to_string(),
            repo_id: repo_id.map(str::to_string),
            created_at_ms,
        })
        .expect("set project default repo");
    match outcome.result {
        CommandResult::ProjectDefaultRepoChanged(project) => project,
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn create_repository_commits_row_policies_event_receipt_snapshot_and_replays() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let personal = seed_personal(&store, CREATED_AT_MS);
    let acme = create_project(&store, "cmd-acme", "ACME", "Acme Operations", UPDATED_AT_MS);

    let checks = vec![
        RepoCheck {
            name: "unit".to_string(),
            command: "cargo test -p acme-core".to_string(),
        },
        RepoCheck {
            name: "lint".to_string(),
            command: "cargo clippy --all-targets".to_string(),
        },
    ];
    let required_checks = vec!["ci".to_string(), "review".to_string()];
    let risky_paths = vec![
        ".github/workflows/**".to_string(),
        "**/migrations/**".to_string(),
    ];
    let repository_id = entity(310);
    let outcome = store
        .create_repository(CreateRepositoryInput {
            command_id: "cmd-app".to_string(),
            payload_hash: "hash-app".to_string(),
            project_id: acme.id.clone(),
            id: repository_id.clone(),
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            github_slug: None,
            github_remote_url: None,
            local_path: Some(LOCAL_PATH.to_string()),
            integration_branch: None,
            release_branch: Some("main".to_string()),
            checks: Some(checks.clone()),
            github_required_checks: Some(required_checks.clone()),
            risky_paths: Some(risky_paths.clone()),
            created_at_ms: LATER_AT_MS,
        })
        .expect("create repository");
    let repository = repository_from_created(&outcome);
    assert_eq!(repository.project_id, acme.id);
    assert_eq!(repository.name, "acme-app");
    assert_eq!(repository.kind, RepositoryKind::Local);
    assert_eq!(repository.github_slug, None);
    assert_eq!(repository.github_remote_url, None);
    assert_eq!(repository.local_path.as_deref(), Some(LOCAL_PATH));
    // An absent integration branch selects the working default.
    assert_eq!(repository.integration_branch, "working");
    assert_eq!(repository.release_branch.as_deref(), Some("main"));
    assert_eq!(repository.checks, checks);
    assert_eq!(repository.github_required_checks, required_checks);
    assert_eq!(repository.risky_paths, risky_paths);
    assert_eq!(repository.id, repository_id);

    // The committed event is host-authored, carries both refs, and matches
    // the contract payload constructor.
    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    assert_eq!(event.event_type, EVENT_REPOSITORY_CREATED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, LATER_AT_MS);
    assert_eq!(
        event.refs,
        EventRefs {
            project_id: Some(acme.id.clone()),
            repo_id: Some(repository.id.clone()),
            ..EventRefs::default()
        }
    );
    assert_eq!(
        event.payload,
        EventPayload::from_repository_created(&RepositoryCreatedPayload {
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            integration_branch: "working".to_string(),
            release_branch: Some("main".to_string()),
        })
    );
    assert_eq!(event.payload.fields["name"], serde_json::json!("acme-app"));
    assert_eq!(
        event.payload.fields["integrationBranch"],
        serde_json::json!("working")
    );

    // Row, ordered policy children, and receipt share the transaction.
    assert_eq!(count_rows(&db, "repositories"), 1);
    assert_eq!(count_rows(&db, "repository_checks"), 2);
    assert_eq!(count_rows(&db, "repository_required_checks"), 2);
    assert_eq!(count_rows(&db, "repository_risky_paths"), 2);
    assert_eq!(
        count_rows(&db, "command_receipts"),
        2,
        "project + repository receipts"
    );
    let receipt = store
        .lookup_command_receipt("cmd-app", "hash-app")
        .expect("receipt lookup")
        .expect("stored receipt");
    assert_eq!(receipt, outcome.result);
    let replay = store
        .replay_command_receipt("cmd-app", "hash-app")
        .expect("replay lookup")
        .expect("replayed outcome");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert!(matches!(
        store.replay_command_receipt("cmd-app", "other-hash"),
        Err(StoreError::Conflict)
    ));
    assert!(
        store
            .replay_command_receipt("cmd-unknown", "hash-unknown")
            .expect("missing replay")
            .is_none()
    );
    assert!(matches!(
        store.replay_command_receipt("", "hash-app"),
        Err(StoreError::InvalidInput(_))
    ));
    assert_eq!(
        count_rows(&db, "command_receipts"),
        2,
        "replay must not write a receipt"
    );
    let conn = Connection::open(&db).expect("direct open");
    let (created_at, updated_at): (i64, i64) = conn
        .query_row(
            "SELECT created_at, updated_at FROM repositories WHERE id = ?1",
            params![repository_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("stored timestamps");
    assert_eq!((created_at, updated_at), (LATER_AT_MS, LATER_AT_MS));
    drop(conn);

    // Reads reconstruct the ordered policy lists; unknown ids are NotFound.
    assert_eq!(
        store.list_repositories().expect("list"),
        vec![repository.clone()]
    );
    assert_eq!(
        store.repository_by_id(&repository.id).expect("read by id"),
        repository
    );
    assert!(matches!(
        store
            .repository_by_id(&entity(999))
            .expect_err("missing repository"),
        StoreError::NotFound
    ));
    assert!(matches!(
        store.repository_by_id("").expect_err("empty repository id"),
        StoreError::InvalidInput(_)
    ));

    // Events filter by repo id finds the creation event.
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                repo_id: Some(repository.id.clone()),
                ..events_query()
            }
        ),
        vec![3]
    );

    // Snapshot nests a path-free RepositorySummary under the owning Project;
    // the personal project has no repositories.
    let snapshot = store.snapshot().expect("snapshot");
    let acme_snapshot = snapshot
        .projects
        .iter()
        .find(|project| project.id == acme.id)
        .expect("acme snapshot");
    assert_eq!(
        acme_snapshot.repositories,
        vec![RepositorySummary {
            id: repository.id.clone(),
            project_id: acme.id.clone(),
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            github_slug: None,
            github_remote_url: None,
            integration_branch: "working".to_string(),
            release_branch: Some("main".to_string()),
            checks: checks.clone(),
            github_required_checks: required_checks.clone(),
            risky_paths: risky_paths.clone(),
        }]
    );
    let value = serde_json::to_value(&acme_snapshot.repositories[0]).expect("serialize summary");
    assert!(
        !value
            .as_object()
            .expect("summary object")
            .contains_key("localPath"),
        "snapshot summaries must omit localPath"
    );
    let personal_snapshot = snapshot
        .projects
        .iter()
        .find(|project| project.id == personal.id)
        .expect("personal snapshot");
    assert!(personal_snapshot.repositories.is_empty());

    // Replay returns the stored result without another row, event, or
    // receipt.
    let replay = store
        .create_repository(CreateRepositoryInput {
            command_id: "cmd-app".to_string(),
            payload_hash: "hash-app".to_string(),
            project_id: acme.id.clone(),
            id: repository_id.clone(),
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            github_slug: None,
            github_remote_url: None,
            local_path: Some(LOCAL_PATH.to_string()),
            integration_branch: None,
            release_branch: Some("main".to_string()),
            checks: Some(checks),
            github_required_checks: Some(required_checks),
            risky_paths: Some(risky_paths),
            created_at_ms: LATER_AT_MS,
        })
        .expect("replay create");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(count_rows(&db, "repositories"), 1);
    assert_eq!(count_rows(&db, "command_receipts"), 2);
    assert_eq!(store.events(&events_query()).expect("events").len(), 3);
    store.close_clean().expect("close clean");
}

#[test]
fn create_repository_refuses_personal_duplicates_and_invalid_payloads_atomically() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let personal = seed_personal(&store, CREATED_AT_MS);
    let acme = create_project(&store, "cmd-acme", "ACME", "Acme Operations", UPDATED_AT_MS);
    let beta = create_project(&store, "cmd-beta", "BETA", "Beta Program", UPDATED_AT_MS);
    let events_before = store.events(&events_query()).expect("events").len();

    // The locked personal Project refuses repository creation.
    let locked = store
        .create_repository(local_repository_input(
            &entity(401),
            "cmd-personal",
            &personal.id,
            "personal-repo",
            LATER_AT_MS,
        ))
        .expect_err("personal lock");
    match locked {
        StoreError::PersonalProjectLocked { field } => assert_eq!(field, "repository"),
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(count_rows(&db, "repositories"), 0);
    assert_eq!(
        count_rows(&db, "command_receipts"),
        2,
        "only the two Project creations stored receipts"
    );
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before
    );

    // Unknown project is NotFound and writes nothing.
    let missing = store
        .create_repository(local_repository_input(
            &entity(402),
            "cmd-missing-project",
            &entity(77),
            "ghost",
            LATER_AT_MS,
        ))
        .expect_err("missing project");
    assert!(matches!(missing, StoreError::NotFound));

    // Typed validation refusals keep their error code and safe field token;
    // each attempt writes no receipt, row, or event and leaves its command id
    // reusable.
    let mut invalid = Vec::new();
    let base = || local_repository_input(&entity(403), "cmd-invalid", &acme.id, "app", LATER_AT_MS);
    let mut input = base();
    input.name = "   ".to_string();
    invalid.push((input, ErrorCode::InvalidCommand, "name"));
    let mut input = base();
    input.kind = RepositoryKind::Github;
    input.github_slug = Some("owner/repo".to_string());
    input.github_remote_url = Some("https://github.com/owner/repo.git".to_string());
    input.local_path = None;
    invalid.push((input, ErrorCode::InvalidCommand, "kind"));
    let mut input = base();
    input.local_path = None;
    invalid.push((input, ErrorCode::InvalidCommand, "localPath"));
    let mut input = base();
    input.local_path = Some("relative/path".to_string());
    invalid.push((input, ErrorCode::InvalidCommand, "localPath"));
    let mut input = base();
    input.github_slug = Some("owner/repo".to_string());
    invalid.push((input, ErrorCode::InvalidCommand, "githubSlug"));
    let mut input = base();
    input.github_remote_url = Some("https://github.com/owner/repo.git".to_string());
    invalid.push((input, ErrorCode::InvalidCommand, "githubRemoteUrl"));
    let mut input = base();
    input.integration_branch = Some("bad..branch".to_string());
    invalid.push((input, ErrorCode::InvalidCommand, "integrationBranch"));
    let mut input = base();
    input.release_branch = Some("-bad".to_string());
    invalid.push((input, ErrorCode::InvalidCommand, "releaseBranch"));
    let mut input = base();
    input.integration_branch = Some("working".to_string());
    input.release_branch = Some("working".to_string());
    invalid.push((input, ErrorCode::InvalidCommand, "releaseBranch"));
    let mut input = base();
    input.checks = Some(vec![
        RepoCheck {
            name: "unit".to_string(),
            command: "cargo test".to_string(),
        },
        RepoCheck {
            name: "unit".to_string(),
            command: "cargo test --all".to_string(),
        },
    ]);
    invalid.push((input, ErrorCode::InvalidCommand, "checks"));
    let mut input = base();
    input.checks = Some(vec![RepoCheck {
        name: "unit".to_string(),
        command: "   ".to_string(),
    }]);
    invalid.push((input, ErrorCode::InvalidCommand, "checks"));
    let mut input = base();
    input.github_required_checks = Some(vec!["ci".to_string(), "ci".to_string()]);
    invalid.push((input, ErrorCode::InvalidCommand, "githubRequiredChecks"));
    let mut input = base();
    input.risky_paths = Some(vec!["/absolute/**".to_string()]);
    invalid.push((input, ErrorCode::InvalidCommand, "riskyPaths"));

    for (index, (mut input, expected_code, expected_field)) in invalid.into_iter().enumerate() {
        input.command_id = format!("cmd-invalid-{index}");
        input.payload_hash = format!("hash-invalid-{index}");
        let refused = store
            .create_repository(input)
            .expect_err("invalid repository payload");
        match refused {
            StoreError::RepositoryValidation(error) => {
                assert_eq!(error.code(), expected_code, "attempt {index}");
                assert_eq!(error.field(), Some(expected_field), "attempt {index}");
                let details = error.details().expect("field details");
                assert_eq!(
                    details.field.as_deref(),
                    Some(expected_field),
                    "attempt {index}"
                );
                assert_eq!(details.repo_id, None, "attempt {index}");
            }
            other => panic!("attempt {index}: unexpected error: {other:?}"),
        }
        assert!(
            store
                .lookup_command_receipt(
                    &format!("cmd-invalid-{index}"),
                    &format!("hash-invalid-{index}")
                )
                .expect("receipt lookup")
                .is_none()
        );
    }
    assert_eq!(count_rows(&db, "repositories"), 0);
    assert_eq!(count_rows(&db, "repository_checks"), 0);
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before
    );

    // A refused command id stays reusable once the payload is valid.
    let mut retry =
        local_repository_input(&entity(403), "cmd-invalid-0", &acme.id, "app", LATER_AT_MS);
    retry.payload_hash = "hash-invalid-0".to_string();
    let created = store.create_repository(retry).expect("reused command id");
    let repository = repository_from_created(&created);
    assert_eq!(repository.integration_branch, "working");
    assert!(repository.release_branch.is_none());
    assert!(repository.checks.is_empty());
    assert!(repository.github_required_checks.is_empty());
    assert!(repository.risky_paths.is_empty());

    // Duplicate project/name conflicts atomically and writes nothing; the
    // same name is allowed in another project.
    let duplicate = store
        .create_repository(local_repository_input(
            &entity(404),
            "cmd-dup",
            &acme.id,
            "app",
            LATER_AT_MS,
        ))
        .expect_err("duplicate name");
    assert!(matches!(duplicate, StoreError::Conflict));
    assert_eq!(count_rows(&db, "repositories"), 1);
    assert!(
        store
            .lookup_command_receipt("cmd-dup", "hash-cmd-dup")
            .expect("receipt lookup")
            .is_none()
    );
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before + 1
    );
    let other_project = store
        .create_repository(local_repository_input(
            &entity(405),
            "cmd-beta-app",
            &beta.id,
            "app",
            LATER_AT_MS,
        ))
        .expect("same name in another project");
    assert_eq!(repository_from_created(&other_project).project_id, beta.id);
    assert_eq!(count_rows(&db, "repositories"), 2);

    // Envelope refusals never reach the writer.
    let negative = store
        .create_repository(local_repository_input(
            &entity(406),
            "cmd-negative",
            &acme.id,
            "negative",
            -1,
        ))
        .expect_err("negative timestamp");
    assert!(matches!(negative, StoreError::InvalidInput(_)));
    let empty_project = store
        .create_repository(local_repository_input(
            &entity(407),
            "cmd-empty",
            "",
            "empty",
            LATER_AT_MS,
        ))
        .expect_err("empty project id");
    assert!(matches!(empty_project, StoreError::InvalidInput(_)));
    let empty_repo = store
        .create_repository(local_repository_input(
            "",
            "cmd-empty-repo",
            &acme.id,
            "empty-repo",
            LATER_AT_MS,
        ))
        .expect_err("empty repository id");
    assert!(matches!(empty_repo, StoreError::InvalidInput(_)));
    assert_eq!(count_rows(&db, "repositories"), 2);
    assert!(
        store
            .lookup_command_receipt("cmd-empty-repo", "hash-cmd-empty-repo")
            .expect("receipt lookup")
            .is_none()
    );
    store.close_clean().expect("close clean");
}

#[test]
fn update_repository_replaces_policies_event_receipt_and_keeps_immutable_fields() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    seed_personal(&store, CREATED_AT_MS);
    let acme = create_project(&store, "cmd-acme", "ACME", "Acme Operations", UPDATED_AT_MS);
    let created = store
        .create_repository(CreateRepositoryInput {
            command_id: "cmd-app".to_string(),
            payload_hash: "hash-app".to_string(),
            project_id: acme.id.clone(),
            id: entity(301),
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            github_slug: None,
            github_remote_url: None,
            local_path: Some(LOCAL_PATH.to_string()),
            integration_branch: Some("working".to_string()),
            release_branch: Some("main".to_string()),
            checks: Some(vec![RepoCheck {
                name: "old".to_string(),
                command: "old-check".to_string(),
            }]),
            github_required_checks: Some(vec!["old-ci".to_string()]),
            risky_paths: Some(vec!["old/**".to_string()]),
            created_at_ms: LATER_AT_MS,
        })
        .expect("create repository");
    let original = repository_from_created(&created);
    let events_before = store.events(&events_query()).expect("events").len();
    let receipts_before = count_rows(&db, "command_receipts");

    let new_checks = vec![
        RepoCheck {
            name: "unit".to_string(),
            command: "cargo test".to_string(),
        },
        RepoCheck {
            name: "lint".to_string(),
            command: "cargo clippy".to_string(),
        },
    ];
    let new_required = vec!["ci".to_string()];
    let new_risky = vec![
        ".github/workflows/**".to_string(),
        "**/migrations/**".to_string(),
    ];
    let update_at_ms = LATER_AT_MS + 5_000;
    let updated = store
        .update_repository(UpdateRepositoryInput {
            command_id: "cmd-update".to_string(),
            payload_hash: "hash-update".to_string(),
            repo_id: original.id.clone(),
            name: "acme-renamed".to_string(),
            integration_branch: "trunk".to_string(),
            release_branch: Some("release".to_string()),
            checks: new_checks.clone(),
            github_required_checks: new_required.clone(),
            risky_paths: new_risky.clone(),
            created_at_ms: update_at_ms,
        })
        .expect("update repository");
    let repository = match &updated.result {
        CommandResult::RepositoryUpdated(repository) => repository.clone(),
        other => panic!("unexpected result: {other:?}"),
    };
    assert_eq!(repository.id, original.id);
    assert_eq!(repository.project_id, acme.id);
    assert_eq!(repository.name, "acme-renamed");
    assert_eq!(repository.kind, RepositoryKind::Local);
    assert_eq!(
        repository.local_path.as_deref(),
        Some(LOCAL_PATH),
        "local path is immutable"
    );
    assert_eq!(repository.github_slug, None);
    assert_eq!(repository.github_remote_url, None);
    assert_eq!(repository.integration_branch, "trunk");
    assert_eq!(repository.release_branch.as_deref(), Some("release"));
    assert_eq!(repository.checks, new_checks);
    assert_eq!(repository.github_required_checks, new_required);
    assert_eq!(repository.risky_paths, new_risky);
    assert_eq!(
        store.list_repositories().expect("list"),
        vec![repository.clone()]
    );

    // The event is host-authored, carries both refs, and matches the current
    // mutable settings.
    assert_eq!(updated.committed_events.len(), 1);
    let event = &updated.committed_events[0];
    assert_eq!(event.event_type, EVENT_REPOSITORY_UPDATED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, update_at_ms);
    assert_eq!(
        event.refs,
        EventRefs {
            project_id: Some(acme.id.clone()),
            repo_id: Some(original.id.clone()),
            ..EventRefs::default()
        }
    );
    assert_eq!(
        event.payload,
        EventPayload::from_repository_updated(&RepositoryUpdatedPayload {
            name: "acme-renamed".to_string(),
            integration_branch: "trunk".to_string(),
            release_branch: Some("release".to_string()),
        })
    );
    assert_eq!(count_rows(&db, "repository_checks"), 2);
    assert_eq!(count_rows(&db, "repository_required_checks"), 1);
    assert_eq!(count_rows(&db, "repository_risky_paths"), 2);
    assert_eq!(count_rows(&db, "command_receipts"), receipts_before + 1);
    let receipt = store
        .lookup_command_receipt("cmd-update", "hash-update")
        .expect("receipt lookup")
        .expect("stored receipt");
    assert_eq!(receipt, updated.result);
    let conn = Connection::open(&db).expect("direct open");
    let (created_at, updated_at): (i64, i64) = conn
        .query_row(
            "SELECT created_at, updated_at FROM repositories WHERE id = ?1",
            params![original.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("stored timestamps");
    assert_eq!((created_at, updated_at), (LATER_AT_MS, update_at_ms));
    drop(conn);

    // Full replacement with empty policy lists and a cleared release branch
    // removes every child row.
    let cleared = store
        .update_repository(UpdateRepositoryInput {
            command_id: "cmd-clear-update".to_string(),
            payload_hash: "hash-clear-update".to_string(),
            repo_id: original.id.clone(),
            name: "acme-renamed".to_string(),
            integration_branch: "working".to_string(),
            release_branch: None,
            checks: Vec::new(),
            github_required_checks: Vec::new(),
            risky_paths: Vec::new(),
            created_at_ms: update_at_ms + 5_000,
        })
        .expect("clear update");
    let cleared_repo = match &cleared.result {
        CommandResult::RepositoryUpdated(repository) => repository.clone(),
        other => panic!("unexpected result: {other:?}"),
    };
    assert_eq!(cleared_repo.release_branch, None);
    assert!(cleared_repo.checks.is_empty());
    assert!(cleared_repo.github_required_checks.is_empty());
    assert!(cleared_repo.risky_paths.is_empty());
    assert_eq!(count_rows(&db, "repository_checks"), 0);
    assert_eq!(count_rows(&db, "repository_required_checks"), 0);
    assert_eq!(count_rows(&db, "repository_risky_paths"), 0);
    let cleared_event = &cleared.committed_events[0];
    assert!(
        !cleared_event.payload.fields.contains_key("releaseBranch"),
        "a cleared release branch is omitted from the event payload"
    );

    // Replay returns the stored result without another event or receipt.
    let replay = store
        .update_repository(UpdateRepositoryInput {
            command_id: "cmd-update".to_string(),
            payload_hash: "hash-update".to_string(),
            repo_id: original.id.clone(),
            name: "acme-renamed".to_string(),
            integration_branch: "trunk".to_string(),
            release_branch: Some("release".to_string()),
            checks: new_checks,
            github_required_checks: new_required,
            risky_paths: new_risky,
            created_at_ms: update_at_ms,
        })
        .expect("replay update");
    assert_eq!(replay.result, updated.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before + 2
    );
    assert_eq!(count_rows(&db, "command_receipts"), receipts_before + 2);
    store.close_clean().expect("close clean");
}

#[test]
fn update_repository_refuses_missing_duplicate_invalid_locked_and_stale_writes() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let personal = seed_personal(&store, CREATED_AT_MS);
    let acme = create_project(&store, "cmd-acme", "ACME", "Acme Operations", UPDATED_AT_MS);
    let app = create_local_repository(
        &store,
        &entity(501),
        "cmd-app",
        &acme.id,
        "app",
        LATER_AT_MS,
    );
    let other = create_local_repository(
        &store,
        &entity(502),
        "cmd-other",
        &acme.id,
        "other",
        LATER_AT_MS,
    );
    // Directly attach a repository row to the locked personal Project to
    // exercise the update lock even though command creation refuses it.
    let personal_repo_id = entity(500);
    {
        let conn = Connection::open(&db).expect("direct open");
        conn.execute(
            "INSERT INTO repositories (id, project_id, name, kind, github_slug, \
             github_remote_url, local_path, integration_branch, release_branch, \
             created_at, updated_at) \
             VALUES (?1, ?2, 'personal-repo', 'local', NULL, NULL, '/home/citizen/personal', \
             'working', NULL, ?3, ?3)",
            params![personal_repo_id, personal.id, LATER_AT_MS],
        )
        .expect("seed personal repository row");
    }
    let events_before = store.events(&events_query()).expect("events").len();
    let receipts_before = count_rows(&db, "command_receipts");

    // Unknown repository is NotFound and writes nothing.
    let missing = store
        .update_repository(UpdateRepositoryInput {
            command_id: "cmd-missing".to_string(),
            payload_hash: "hash-missing".to_string(),
            repo_id: entity(77),
            name: "ghost".to_string(),
            integration_branch: "working".to_string(),
            release_branch: None,
            checks: Vec::new(),
            github_required_checks: Vec::new(),
            risky_paths: Vec::new(),
            created_at_ms: LATER_AT_MS + 5_000,
        })
        .expect_err("missing repository");
    assert!(matches!(missing, StoreError::NotFound));
    assert!(
        store
            .lookup_command_receipt("cmd-missing", "hash-missing")
            .expect("receipt lookup")
            .is_none()
    );

    // Personal project lock keeps field `repository`.
    let locked = store
        .update_repository(UpdateRepositoryInput {
            command_id: "cmd-lock".to_string(),
            payload_hash: "hash-lock".to_string(),
            repo_id: personal_repo_id.clone(),
            name: "renamed".to_string(),
            integration_branch: "working".to_string(),
            release_branch: None,
            checks: Vec::new(),
            github_required_checks: Vec::new(),
            risky_paths: Vec::new(),
            created_at_ms: LATER_AT_MS + 5_000,
        })
        .expect_err("personal lock");
    match locked {
        StoreError::PersonalProjectLocked { field } => assert_eq!(field, "repository"),
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(
        store
            .repository_by_id(&personal_repo_id)
            .expect("personal repo still present")
            .name,
        "personal-repo"
    );

    // Duplicate name conflicts atomically.
    let duplicate = store
        .update_repository(UpdateRepositoryInput {
            command_id: "cmd-dup".to_string(),
            payload_hash: "hash-dup".to_string(),
            repo_id: app.id.clone(),
            name: "other".to_string(),
            integration_branch: "working".to_string(),
            release_branch: None,
            checks: Vec::new(),
            github_required_checks: Vec::new(),
            risky_paths: Vec::new(),
            created_at_ms: LATER_AT_MS + 5_000,
        })
        .expect_err("duplicate name");
    assert!(matches!(duplicate, StoreError::Conflict));

    // Typed validation refusals.
    for (index, mutate) in [
        (0usize, "empty name"),
        (1, "bad branch"),
        (2, "same branch"),
        (3, "duplicate check"),
        (4, "bad risky path"),
    ] {
        let mut input = UpdateRepositoryInput {
            command_id: format!("cmd-invalid-{mutate}"),
            payload_hash: format!("hash-invalid-{mutate}"),
            repo_id: app.id.clone(),
            name: "valid".to_string(),
            integration_branch: "working".to_string(),
            release_branch: None,
            checks: Vec::new(),
            github_required_checks: Vec::new(),
            risky_paths: Vec::new(),
            created_at_ms: LATER_AT_MS + 5_000,
        };
        match index {
            0 => input.name = "   ".to_string(),
            1 => input.integration_branch = "bad..branch".to_string(),
            2 => {
                input.integration_branch = "main".to_string();
                input.release_branch = Some("main".to_string());
            }
            3 => {
                input.checks = vec![
                    RepoCheck {
                        name: "unit".to_string(),
                        command: "a".to_string(),
                    },
                    RepoCheck {
                        name: "unit".to_string(),
                        command: "b".to_string(),
                    },
                ];
            }
            4 => input.risky_paths = vec!["/absolute/**".to_string()],
            _ => unreachable!(),
        }
        let error = store.update_repository(input).expect_err("invalid update");
        assert!(
            matches!(error, StoreError::RepositoryValidation(_)),
            "mutation {mutate}: {error:?}"
        );
        assert!(
            store
                .lookup_command_receipt(
                    &format!("cmd-invalid-{mutate}"),
                    &format!("hash-invalid-{mutate}")
                )
                .expect("receipt lookup")
                .is_none()
        );
    }

    // A timestamp older than the stored row is refused without writes.
    let stale = store
        .update_repository(UpdateRepositoryInput {
            command_id: "cmd-stale".to_string(),
            payload_hash: "hash-stale".to_string(),
            repo_id: app.id.clone(),
            name: "stale".to_string(),
            integration_branch: "working".to_string(),
            release_branch: None,
            checks: Vec::new(),
            github_required_checks: Vec::new(),
            risky_paths: Vec::new(),
            created_at_ms: LATER_AT_MS - 1,
        })
        .expect_err("stale timestamp");
    assert!(matches!(stale, StoreError::InvalidInput(_)));

    // Nothing above wrote a row, receipt, or event.
    let stored_app = store.repository_by_id(&app.id).expect("read app");
    assert_eq!(stored_app, app);
    let stored_other = store.repository_by_id(&other.id).expect("read other");
    assert_eq!(stored_other, other);
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before
    );
    assert_eq!(count_rows(&db, "command_receipts"), receipts_before);
    store.close_clean().expect("close clean");
}

#[test]
fn list_repositories_orders_by_created_at_then_id_and_reconstructs_policy_positions() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    seed_personal(&store, CREATED_AT_MS);
    let acme = create_project(&store, "cmd-acme", "ACME", "Acme Operations", UPDATED_AT_MS);

    // Creation timestamps, not insertion order, drive list ordering.
    create_local_repository(
        &store,
        &entity(601),
        "cmd-first",
        &acme.id,
        "first",
        LATER_AT_MS + 9_000,
    );
    create_local_repository(
        &store,
        &entity(602),
        "cmd-second",
        &acme.id,
        "second",
        LATER_AT_MS,
    );
    create_local_repository(
        &store,
        &entity(603),
        "cmd-third",
        &acme.id,
        "third",
        LATER_AT_MS + 5_000,
    );
    let names: Vec<String> = store
        .list_repositories()
        .expect("list")
        .into_iter()
        .map(|repository| repository.name)
        .collect();
    assert_eq!(names, vec!["second", "third", "first"]);

    // Equal timestamps tie-break by id, and policy rows reconstruct by
    // position regardless of physical insertion order.
    let tie_time = LATER_AT_MS + 10_000;
    let conn = Connection::open(&db).expect("direct open");
    for id in ["row-b", "row-a"] {
        conn.execute(
            "INSERT INTO repositories (id, project_id, name, kind, github_slug, \
             github_remote_url, local_path, integration_branch, release_branch, \
             created_at, updated_at) \
             VALUES (?1, ?2, ?1, 'local', NULL, NULL, '/home/citizen/tie', 'working', NULL, \
             ?3, ?3)",
            params![id, acme.id, tie_time],
        )
        .expect("seed tie repository");
    }
    conn.execute(
        "INSERT INTO repository_checks (repo_id, position, name, command) \
         VALUES ('row-a', 1, 'second', 'b'), ('row-a', 0, 'first', 'a')",
        [],
    )
    .expect("seed checks");
    conn.execute(
        "INSERT INTO repository_required_checks (repo_id, position, name) \
         VALUES ('row-a', 1, 'check-b'), ('row-a', 0, 'check-a')",
        [],
    )
    .expect("seed required checks");
    conn.execute(
        "INSERT INTO repository_risky_paths (repo_id, position, glob) \
         VALUES ('row-a', 1, '**/b/**'), ('row-a', 0, '**/a/**')",
        [],
    )
    .expect("seed risky paths");
    drop(conn);

    let listed = store.list_repositories().expect("list");
    let names: Vec<String> = listed
        .iter()
        .map(|repository| repository.name.clone())
        .collect();
    assert_eq!(names, vec!["second", "third", "first", "row-a", "row-b"]);
    let row_a = store.repository_by_id("row-a").expect("read row-a");
    assert_eq!(
        row_a.checks,
        vec![
            RepoCheck {
                name: "first".to_string(),
                command: "a".to_string(),
            },
            RepoCheck {
                name: "second".to_string(),
                command: "b".to_string(),
            },
        ]
    );
    assert_eq!(row_a.github_required_checks, vec!["check-a", "check-b"]);
    assert_eq!(row_a.risky_paths, vec!["**/a/**", "**/b/**"]);
    assert_eq!(listed[3], row_a);
    store.close_clean().expect("close clean");
}

#[test]
fn set_and_clear_project_default_repo_validates_events_receipts_idempotence_and_locks() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let personal = seed_personal(&store, CREATED_AT_MS);
    let acme = create_project(&store, "cmd-acme", "ACME", "Acme Operations", UPDATED_AT_MS);
    let beta = create_project(&store, "cmd-beta", "BETA", "Beta Program", UPDATED_AT_MS);
    let app = create_local_repository(
        &store,
        &entity(701),
        "cmd-app",
        &acme.id,
        "app",
        LATER_AT_MS,
    );
    let second = create_local_repository(
        &store,
        &entity(702),
        "cmd-second",
        &acme.id,
        "second",
        LATER_AT_MS,
    );
    let beta_repo = create_local_repository(
        &store,
        &entity(703),
        "cmd-beta-repo",
        &beta.id,
        "beta-repo",
        LATER_AT_MS,
    );

    // Setting a default updates the Project, emits a project-only-refs event,
    // and stores the receipt.
    let set_at = LATER_AT_MS + 5_000;
    let outcome = store
        .set_project_default_repo(SetProjectDefaultRepoInput {
            command_id: "cmd-default".to_string(),
            payload_hash: "hash-default".to_string(),
            project_id: acme.id.clone(),
            repo_id: Some(app.id.clone()),
            created_at_ms: set_at,
        })
        .expect("set default repo");
    let project = match &outcome.result {
        CommandResult::ProjectDefaultRepoChanged(project) => project.clone(),
        other => panic!("unexpected result: {other:?}"),
    };
    assert_eq!(project.id, acme.id);
    assert_eq!(project.default_repo_id.as_deref(), Some(app.id.as_str()));
    assert_eq!(project.created_at, UPDATED_AT_RFC3339);
    assert_eq!(project.updated_at, "2023-11-14T22:13:35.000Z");
    assert_eq!(project.key, "ACME");
    assert_eq!(project.kind, ProjectKind::Standard);
    assert_eq!(project.autonomy, AutonomyLevel::OpenPr);
    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    assert_eq!(event.event_type, EVENT_PROJECT_DEFAULT_REPO_CHANGED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, set_at);
    assert_eq!(
        event.refs,
        EventRefs {
            project_id: Some(acme.id.clone()),
            ..EventRefs::default()
        },
        "default-repo events reference only the Project"
    );
    assert_eq!(
        event.payload,
        EventPayload::from_project_default_repo_changed(&ProjectDefaultRepoChangedPayload {
            key: "ACME".to_string(),
            default_repo_id: Some(app.id.clone()),
        })
    );
    assert_eq!(
        store
            .project_by_id(&acme.id)
            .expect("read project")
            .expect("row")
            .default_repo_id
            .as_deref(),
        Some(app.id.as_str())
    );
    let receipt = store
        .lookup_command_receipt("cmd-default", "hash-default")
        .expect("receipt lookup")
        .expect("stored receipt");
    assert_eq!(receipt, outcome.result);

    // Setting the same default again mirrors the Curved set convention: the
    // row timestamp advances and a fresh event is emitted.
    let same_at = set_at + 5_000;
    let same = set_default_repository(&store, "cmd-same", &acme.id, Some(&app.id), same_at);
    assert_eq!(same.default_repo_id.as_deref(), Some(app.id.as_str()));
    assert_eq!(same.updated_at, "2023-11-14T22:13:40.000Z");

    // Replacing the default with another same-project Repository emits the
    // new identifier.
    let replaced_at = same_at + 5_000;
    let replaced = store
        .set_project_default_repo(SetProjectDefaultRepoInput {
            command_id: "cmd-replace".to_string(),
            payload_hash: "hash-replace".to_string(),
            project_id: acme.id.clone(),
            repo_id: Some(second.id.clone()),
            created_at_ms: replaced_at,
        })
        .expect("replace default");
    match &replaced.result {
        CommandResult::ProjectDefaultRepoChanged(project) => {
            assert_eq!(project.default_repo_id.as_deref(), Some(second.id.as_str()));
        }
        other => panic!("unexpected result: {other:?}"),
    }
    assert_eq!(
        replaced.committed_events[0].payload.fields["defaultRepoId"],
        serde_json::json!(second.id)
    );

    // Cross-project and unknown repositories are refused with the stable
    // defaultRepoId field and write nothing.
    let events_after_set = store.events(&events_query()).expect("events").len();
    let receipts_after_set = count_rows(&db, "command_receipts");
    for (command_id, repo_id) in [
        ("cmd-cross", beta_repo.id.clone()),
        ("cmd-unknown", entity(999)),
    ] {
        let refused = store
            .set_project_default_repo(SetProjectDefaultRepoInput {
                command_id: command_id.to_string(),
                payload_hash: format!("hash-{command_id}"),
                project_id: acme.id.clone(),
                repo_id: Some(repo_id),
                created_at_ms: replaced_at + 5_000,
            })
            .expect_err("invalid default repo");
        match refused {
            StoreError::RepositoryValidation(error) => {
                assert_eq!(error.code(), ErrorCode::InvalidCommand);
                assert_eq!(error.field(), Some("defaultRepoId"));
                assert_eq!(
                    error.message(),
                    "default repository must belong to the project"
                );
                let details = error.details().expect("details");
                assert_eq!(details.field.as_deref(), Some("defaultRepoId"));
                assert_eq!(details.repo_id, None);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(
            store
                .lookup_command_receipt(command_id, &format!("hash-{command_id}"))
                .expect("receipt lookup")
                .is_none()
        );
    }
    assert_eq!(
        store
            .project_by_id(&acme.id)
            .expect("read project")
            .expect("row")
            .default_repo_id
            .as_deref(),
        Some(second.id.as_str())
    );

    // The locked personal Project refuses both set and clear with field
    // defaultRepoId and writes nothing.
    for (command_id, repo_id, has_repo) in [
        ("cmd-lock-set", Some(app.id.clone()), true),
        ("cmd-lock-clear", None, false),
    ] {
        let refused = store
            .set_project_default_repo(SetProjectDefaultRepoInput {
                command_id: command_id.to_string(),
                payload_hash: format!("hash-{command_id}"),
                project_id: personal.id.clone(),
                repo_id,
                created_at_ms: replaced_at + 5_000,
            })
            .expect_err("personal default lock");
        match refused {
            StoreError::PersonalProjectLocked { field } => {
                assert_eq!(field, "defaultRepoId", "has_repo={has_repo}");
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert!(
            store
                .lookup_command_receipt(command_id, &format!("hash-{command_id}"))
                .expect("receipt lookup")
                .is_none()
        );
    }
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_after_set
    );
    assert_eq!(count_rows(&db, "command_receipts"), receipts_after_set);

    // A stale timestamp is refused before any write, even for a no-op clear.
    let stale = store
        .set_project_default_repo(SetProjectDefaultRepoInput {
            command_id: "cmd-stale".to_string(),
            payload_hash: "hash-stale".to_string(),
            project_id: acme.id.clone(),
            repo_id: Some(app.id.clone()),
            created_at_ms: replaced_at - 1,
        })
        .expect_err("stale default change");
    assert!(matches!(stale, StoreError::InvalidInput(_)));

    // An unknown Project is NotFound.
    let missing = store
        .set_project_default_repo(SetProjectDefaultRepoInput {
            command_id: "cmd-missing".to_string(),
            payload_hash: "hash-missing".to_string(),
            project_id: entity(77),
            repo_id: Some(app.id.clone()),
            created_at_ms: replaced_at + 5_000,
        })
        .expect_err("missing project");
    assert!(matches!(missing, StoreError::NotFound));

    // Envelope refusals never reach the writer.
    let empty_project = store
        .set_project_default_repo(SetProjectDefaultRepoInput {
            command_id: "cmd-empty-project".to_string(),
            payload_hash: "hash-empty-project".to_string(),
            project_id: String::new(),
            repo_id: None,
            created_at_ms: replaced_at + 5_000,
        })
        .expect_err("empty project id");
    assert!(matches!(empty_project, StoreError::InvalidInput(_)));
    let empty_repo = store
        .set_project_default_repo(SetProjectDefaultRepoInput {
            command_id: "cmd-empty-repo".to_string(),
            payload_hash: "hash-empty-repo".to_string(),
            project_id: acme.id.clone(),
            repo_id: Some(String::new()),
            created_at_ms: replaced_at + 5_000,
        })
        .expect_err("empty repository id");
    assert!(matches!(empty_repo, StoreError::InvalidInput(_)));

    // Clearing the default nulls the column, advances updated_at, and emits
    // a key-only event omitting defaultRepoId.
    let clear_at = replaced_at + 5_000;
    let cleared = store
        .set_project_default_repo(SetProjectDefaultRepoInput {
            command_id: "cmd-clear".to_string(),
            payload_hash: "hash-clear".to_string(),
            project_id: acme.id.clone(),
            repo_id: None,
            created_at_ms: clear_at,
        })
        .expect("clear default");
    match &cleared.result {
        CommandResult::ProjectDefaultRepoChanged(project) => {
            assert_eq!(project.default_repo_id, None);
        }
        other => panic!("unexpected result: {other:?}"),
    }
    assert_eq!(cleared.committed_events.len(), 1);
    assert_eq!(
        cleared.committed_events[0].payload,
        EventPayload::from_project_default_repo_changed(&ProjectDefaultRepoChangedPayload {
            key: "ACME".to_string(),
            default_repo_id: None,
        })
    );
    assert!(
        !cleared.committed_events[0]
            .payload
            .fields
            .contains_key("defaultRepoId"),
        "a cleared default omits defaultRepoId"
    );
    let after_clear = store
        .project_by_id(&acme.id)
        .expect("read project")
        .expect("row");
    assert_eq!(after_clear.default_repo_id, None);

    // Clearing an already-unset default is an idempotent success mirroring
    // the Curved clear convention: receipt stored, no event, no timestamp
    // change.
    let noop_events = store.events(&events_query()).expect("events").len();
    let noop_receipts = count_rows(&db, "command_receipts");
    let noop = store
        .set_project_default_repo(SetProjectDefaultRepoInput {
            command_id: "cmd-clear-noop".to_string(),
            payload_hash: "hash-clear-noop".to_string(),
            project_id: acme.id.clone(),
            repo_id: None,
            created_at_ms: clear_at + 5_000,
        })
        .expect("idempotent clear");
    match &noop.result {
        CommandResult::ProjectDefaultRepoChanged(project) => {
            assert_eq!(project.default_repo_id, None);
            assert_eq!(project.updated_at, after_clear.updated_at);
        }
        other => panic!("unexpected result: {other:?}"),
    }
    assert!(noop.committed_events.is_empty());
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        noop_events
    );
    assert_eq!(count_rows(&db, "command_receipts"), noop_receipts + 1);
    assert!(
        store
            .lookup_command_receipt("cmd-clear-noop", "hash-clear-noop")
            .expect("receipt lookup")
            .is_some()
    );

    // Replay of the original set command returns the stored result without
    // committing another event or changing the cleared Project.
    let replay = store
        .set_project_default_repo(SetProjectDefaultRepoInput {
            command_id: "cmd-default".to_string(),
            payload_hash: "hash-default".to_string(),
            project_id: acme.id.clone(),
            repo_id: Some(app.id.clone()),
            created_at_ms: set_at,
        })
        .expect("replay set default");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(
        store
            .project_by_id(&acme.id)
            .expect("read project")
            .expect("row")
            .default_repo_id,
        None
    );
    store.close_clean().expect("close clean");
}

#[test]
fn remove_repository_refuses_personal_default_and_future_reference_atomically() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    let personal = seed_personal(&store, CREATED_AT_MS);
    let acme = create_project(&store, "cmd-acme", "ACME", "Acme Operations", UPDATED_AT_MS);
    let app = create_local_repository(
        &store,
        &entity(801),
        "cmd-app",
        &acme.id,
        "app",
        LATER_AT_MS,
    );
    let later = LATER_AT_MS + 5_000;

    // A default Repository refuses removal with structured details and
    // writes nothing.
    let project = set_default_repository(&store, "cmd-default", &acme.id, Some(&app.id), later);
    assert_eq!(project.default_repo_id.as_deref(), Some(app.id.as_str()));
    let events_before = store.events(&events_query()).expect("events").len();
    let receipts_before = count_rows(&db, "command_receipts");
    let refused = store
        .remove_repository(RemoveRepositoryInput {
            command_id: "cmd-remove-default".to_string(),
            payload_hash: "hash-remove-default".to_string(),
            repo_id: app.id.clone(),
            created_at_ms: later + 5_000,
        })
        .expect_err("default repository removal");
    match refused {
        StoreError::RepositoryValidation(error) => {
            assert_eq!(error.code(), ErrorCode::Conflict);
            assert_eq!(error.field(), Some("defaultRepoId"));
            assert_eq!(error.message(), "repository is the project default");
            let details = error.details().expect("details");
            assert_eq!(details.repo_id.as_deref(), Some(app.id.as_str()));
            assert_eq!(details.field.as_deref(), Some("defaultRepoId"));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(store.repository_by_id(&app.id).expect("row remains"), app);
    assert_eq!(count_rows(&db, "repository_checks"), 0);
    assert!(
        store
            .lookup_command_receipt("cmd-remove-default", "hash-remove-default")
            .expect("receipt lookup")
            .is_none()
    );
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before
    );
    assert_eq!(count_rows(&db, "command_receipts"), receipts_before);

    // The locked personal Project refuses removal even for a row attached
    // directly in the schema.
    let personal_repo_id = entity(600);
    {
        let conn = Connection::open(&db).expect("direct open");
        conn.execute(
            "INSERT INTO repositories (id, project_id, name, kind, github_slug, \
             github_remote_url, local_path, integration_branch, release_branch, \
             created_at, updated_at) \
             VALUES (?1, ?2, 'personal-repo', 'local', NULL, NULL, '/home/citizen/personal', \
             'working', NULL, ?3, ?3)",
            params![personal_repo_id, personal.id, later],
        )
        .expect("seed personal repository row");
    }
    let locked = store
        .remove_repository(RemoveRepositoryInput {
            command_id: "cmd-remove-locked".to_string(),
            payload_hash: "hash-remove-locked".to_string(),
            repo_id: personal_repo_id.clone(),
            created_at_ms: later + 5_000,
        })
        .expect_err("personal repository removal");
    match locked {
        StoreError::PersonalProjectLocked { field } => assert_eq!(field, "repository"),
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(
        store.repository_by_id(&personal_repo_id).is_ok(),
        "personal row remains"
    );

    // Unknown repository is NotFound.
    let missing = store
        .remove_repository(RemoveRepositoryInput {
            command_id: "cmd-remove-missing".to_string(),
            payload_hash: "hash-remove-missing".to_string(),
            repo_id: entity(77),
            created_at_ms: later + 5_000,
        })
        .expect_err("missing repository");
    assert!(matches!(missing, StoreError::NotFound));

    // Clear the default so removal reaches the foreign-key restriction.
    set_default_repository(&store, "cmd-clear-default", &acme.id, None, later + 5_000);
    let events_before = store.events(&events_query()).expect("events").len();

    // A future restricting reference (modeled by an added table) fails
    // closed to Conflict and restores every repository row.
    let admin = Connection::open(&db).expect("admin open");
    admin
        .execute_batch(
            "CREATE TABLE future_tasks (
                 id TEXT PRIMARY KEY,
                 repo_id TEXT NOT NULL
                     REFERENCES repositories (id) ON DELETE RESTRICT ON UPDATE RESTRICT
             );",
        )
        .expect("create future reference table");
    admin
        .execute(
            "INSERT INTO future_tasks (id, repo_id) VALUES ('t1', ?1)",
            params![app.id],
        )
        .expect("insert restricting task");
    let removed_at = later + 5_000;
    let blocked = store
        .remove_repository(RemoveRepositoryInput {
            command_id: "cmd-remove-blocked".to_string(),
            payload_hash: "hash-remove-blocked".to_string(),
            repo_id: app.id.clone(),
            created_at_ms: removed_at,
        })
        .expect_err("restricting reference");
    assert!(matches!(blocked, StoreError::Conflict), "{blocked:?}");
    assert_eq!(store.repository_by_id(&app.id).expect("row remains"), app);
    assert!(
        store
            .lookup_command_receipt("cmd-remove-blocked", "hash-remove-blocked")
            .expect("receipt lookup")
            .is_none()
    );
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before
    );

    // Stale timestamps are refused without writes.
    admin
        .execute("DELETE FROM future_tasks", [])
        .expect("drop future reference");
    let stale = store
        .remove_repository(RemoveRepositoryInput {
            command_id: "cmd-remove-stale".to_string(),
            payload_hash: "hash-remove-stale".to_string(),
            repo_id: app.id.clone(),
            created_at_ms: LATER_AT_MS - 1,
        })
        .expect_err("stale removal");
    assert!(matches!(stale, StoreError::InvalidInput(_)));
    assert!(store.repository_by_id(&app.id).is_ok());
    store.close_clean().expect("close clean");
}

#[test]
fn remove_repository_commits_cascade_event_receipt_replay_and_leaves_filesystem() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    seed_personal(&store, CREATED_AT_MS);
    let acme = create_project(&store, "cmd-acme", "ACME", "Acme Operations", UPDATED_AT_MS);

    // The store never touches the local source tree.
    let source_dir = tempdir().expect("source dir");
    let sentinel = source_dir.path().join("keep.txt");
    std::fs::write(&sentinel, "keep").expect("write sentinel");
    let created = store
        .create_repository(CreateRepositoryInput {
            command_id: "cmd-app".to_string(),
            payload_hash: "hash-app".to_string(),
            project_id: acme.id.clone(),
            id: entity(901),
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            github_slug: None,
            github_remote_url: None,
            local_path: Some(source_dir.path().to_string_lossy().into_owned()),
            integration_branch: Some("working".to_string()),
            release_branch: Some("main".to_string()),
            checks: Some(vec![RepoCheck {
                name: "unit".to_string(),
                command: "cargo test".to_string(),
            }]),
            github_required_checks: Some(vec!["ci".to_string()]),
            risky_paths: Some(vec![".github/**".to_string()]),
            created_at_ms: LATER_AT_MS,
        })
        .expect("create repository");
    let repository = repository_from_created(&created);
    let removed_at = LATER_AT_MS + 5_000;
    let events_before = store.events(&events_query()).expect("events").len();
    let receipts_before = count_rows(&db, "command_receipts");

    let outcome = store
        .remove_repository(RemoveRepositoryInput {
            command_id: "cmd-remove".to_string(),
            payload_hash: "hash-remove".to_string(),
            repo_id: repository.id.clone(),
            created_at_ms: removed_at,
        })
        .expect("remove repository");
    let removed = match &outcome.result {
        CommandResult::RepositoryRemoved(removed) => removed.clone(),
        other => panic!("unexpected result: {other:?}"),
    };
    // The removed result is the full Repository row including policies.
    assert_eq!(removed, repository);
    assert_eq!(outcome.committed_events.len(), 1);
    let event = &outcome.committed_events[0];
    assert_eq!(event.event_type, EVENT_REPOSITORY_REMOVED);
    assert_eq!(
        event.actor,
        EventActor {
            kind: ActorKind::Host
        }
    );
    assert_eq!(event.created_at_ms, removed_at);
    assert_eq!(
        event.refs,
        EventRefs {
            project_id: Some(acme.id.clone()),
            repo_id: Some(repository.id.clone()),
            ..EventRefs::default()
        }
    );
    assert_eq!(
        event.payload,
        EventPayload::from_repository_removed(&RepositoryRemovedPayload {
            name: "acme-app".to_string(),
        })
    );

    assert_eq!(count_rows(&db, "repositories"), 0);
    assert_eq!(count_rows(&db, "repository_checks"), 0);
    assert_eq!(count_rows(&db, "repository_required_checks"), 0);
    assert_eq!(count_rows(&db, "repository_risky_paths"), 0);
    assert_eq!(count_rows(&db, "command_receipts"), receipts_before + 1);
    let receipt = store
        .lookup_command_receipt("cmd-remove", "hash-remove")
        .expect("receipt lookup")
        .expect("stored receipt");
    assert_eq!(receipt, outcome.result);
    assert!(matches!(
        store.repository_by_id(&repository.id).expect_err("removed"),
        StoreError::NotFound
    ));
    assert!(store.list_repositories().expect("list").is_empty());
    let snapshot = store.snapshot().expect("snapshot");
    assert!(
        snapshot
            .projects
            .iter()
            .all(|project| project.repositories.is_empty())
    );
    // The local source tree is untouched.
    assert_eq!(
        std::fs::read_to_string(&sentinel).expect("sentinel remains"),
        "keep"
    );

    // Replay returns the stored result without another event.
    let replay = store
        .remove_repository(RemoveRepositoryInput {
            command_id: "cmd-remove".to_string(),
            payload_hash: "hash-remove".to_string(),
            repo_id: repository.id.clone(),
            created_at_ms: removed_at,
        })
        .expect("replay remove");
    assert_eq!(replay.result, outcome.result);
    assert!(replay.committed_events.is_empty());
    assert_eq!(
        store.events(&events_query()).expect("events").len(),
        events_before + 1
    );
    assert_eq!(count_rows(&db, "command_receipts"), receipts_before + 1);
    store.close_clean().expect("close clean");
}

#[test]
fn forced_event_failure_rolls_back_repository_writes() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");
    seed_personal(&store, CREATED_AT_MS);
    let acme = create_project(&store, "cmd-acme", "ACME", "Acme Operations", UPDATED_AT_MS);

    let admin = Connection::open(&db).expect("admin connection");
    admin
        .execute_batch(
            "PRAGMA busy_timeout = 5000;
             CREATE TRIGGER fail_repository_created
             BEFORE INSERT ON events
             WHEN NEW.type = 'repository_created'
             BEGIN
                 SELECT RAISE(ABORT, 'forced repository_created failure');
             END;",
        )
        .expect("install failure trigger");

    let failed_create = store
        .create_repository(CreateRepositoryInput {
            command_id: "cmd-app".to_string(),
            payload_hash: "hash-app".to_string(),
            project_id: acme.id.clone(),
            id: entity(950),
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            github_slug: None,
            github_remote_url: None,
            local_path: Some(LOCAL_PATH.to_string()),
            integration_branch: None,
            release_branch: None,
            checks: Some(vec![RepoCheck {
                name: "unit".to_string(),
                command: "cargo test".to_string(),
            }]),
            github_required_checks: Some(vec!["ci".to_string()]),
            risky_paths: Some(vec![".github/**".to_string()]),
            created_at_ms: LATER_AT_MS,
        })
        .expect_err("forced create failure");
    assert!(matches!(
        failed_create,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));
    assert_eq!(count_rows(&db, "repositories"), 0);
    assert_eq!(count_rows(&db, "repository_checks"), 0);
    assert_eq!(count_rows(&db, "repository_required_checks"), 0);
    assert_eq!(count_rows(&db, "repository_risky_paths"), 0);
    assert!(
        store
            .lookup_command_receipt("cmd-app", "hash-app")
            .expect("receipt lookup")
            .is_none()
    );
    assert_eq!(store.events(&events_query()).expect("events").len(), 2);

    // After the trigger drops the same command commits cleanly.
    admin
        .execute_batch("DROP TRIGGER fail_repository_created;")
        .expect("drop trigger");
    let created = store
        .create_repository(CreateRepositoryInput {
            command_id: "cmd-app".to_string(),
            payload_hash: "hash-app".to_string(),
            project_id: acme.id.clone(),
            id: entity(950),
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            github_slug: None,
            github_remote_url: None,
            local_path: Some(LOCAL_PATH.to_string()),
            integration_branch: None,
            release_branch: None,
            checks: Some(vec![RepoCheck {
                name: "unit".to_string(),
                command: "cargo test".to_string(),
            }]),
            github_required_checks: Some(vec!["ci".to_string()]),
            risky_paths: Some(vec![".github/**".to_string()]),
            created_at_ms: LATER_AT_MS,
        })
        .expect("create after rollback");
    let repository = repository_from_created(&created);

    // A forced update-event failure rolls the row and child replacement
    // back with the receipt.
    admin
        .execute_batch(
            "CREATE TRIGGER fail_repository_updated
             BEFORE INSERT ON events
             WHEN NEW.type = 'repository_updated'
             BEGIN
                 SELECT RAISE(ABORT, 'forced repository_updated failure');
             END;",
        )
        .expect("install update failure trigger");
    let failed_update = store
        .update_repository(UpdateRepositoryInput {
            command_id: "cmd-update".to_string(),
            payload_hash: "hash-update".to_string(),
            repo_id: repository.id.clone(),
            name: "changed".to_string(),
            integration_branch: "trunk".to_string(),
            release_branch: Some("release".to_string()),
            checks: Vec::new(),
            github_required_checks: Vec::new(),
            risky_paths: Vec::new(),
            created_at_ms: LATER_AT_MS + 5_000,
        })
        .expect_err("forced update failure");
    assert!(matches!(
        failed_update,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));
    assert_eq!(
        store
            .repository_by_id(&repository.id)
            .expect("row unchanged"),
        repository
    );
    assert_eq!(count_rows(&db, "repository_checks"), 1);
    assert_eq!(count_rows(&db, "repository_required_checks"), 1);
    assert_eq!(count_rows(&db, "repository_risky_paths"), 1);
    assert!(
        store
            .lookup_command_receipt("cmd-update", "hash-update")
            .expect("receipt lookup")
            .is_none()
    );
    admin
        .execute_batch("DROP TRIGGER fail_repository_updated;")
        .expect("drop update trigger");

    // A forced removed-event failure restores the deleted row and children.
    admin
        .execute_batch(
            "CREATE TRIGGER fail_repository_removed
             BEFORE INSERT ON events
             WHEN NEW.type = 'repository_removed'
             BEGIN
                 SELECT RAISE(ABORT, 'forced repository_removed failure');
             END;",
        )
        .expect("install remove failure trigger");
    let failed_remove = store
        .remove_repository(RemoveRepositoryInput {
            command_id: "cmd-remove".to_string(),
            payload_hash: "hash-remove".to_string(),
            repo_id: repository.id.clone(),
            created_at_ms: LATER_AT_MS + 5_000,
        })
        .expect_err("forced remove failure");
    assert!(matches!(
        failed_remove,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));
    assert_eq!(
        store
            .repository_by_id(&repository.id)
            .expect("row restored"),
        repository
    );
    assert_eq!(count_rows(&db, "repository_checks"), 1);
    assert!(
        store
            .lookup_command_receipt("cmd-remove", "hash-remove")
            .expect("receipt lookup")
            .is_none()
    );
    admin
        .execute_batch("DROP TRIGGER fail_repository_removed;")
        .expect("drop remove trigger");

    // A forced default-repo-event failure rolls the Project row back.
    admin
        .execute_batch(
            "CREATE TRIGGER fail_default_repo
             BEFORE INSERT ON events
             WHEN NEW.type = 'project_default_repo_changed'
             BEGIN
                 SELECT RAISE(ABORT, 'forced project_default_repo_changed failure');
             END;",
        )
        .expect("install default failure trigger");
    let failed_default = store
        .set_project_default_repo(SetProjectDefaultRepoInput {
            command_id: "cmd-default".to_string(),
            payload_hash: "hash-default".to_string(),
            project_id: acme.id.clone(),
            repo_id: Some(repository.id.clone()),
            created_at_ms: LATER_AT_MS + 5_000,
        })
        .expect_err("forced default failure");
    assert!(matches!(
        failed_default,
        StoreError::Conflict | StoreError::Sqlite(_)
    ));
    let unchanged_project = store
        .project_by_id(&acme.id)
        .expect("read project")
        .expect("project row");
    assert_eq!(unchanged_project.default_repo_id, None);
    assert!(
        store
            .lookup_command_receipt("cmd-default", "hash-default")
            .expect("receipt lookup")
            .is_none()
    );
    admin
        .execute_batch("DROP TRIGGER fail_default_repo;")
        .expect("drop default trigger");
    store.close_clean().expect("close clean");
}

#[test]
fn events_store_and_filter_repo_id_without_changing_legacy_events() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let seq1 = store
        .append_event(new_event(
            "first",
            1_000,
            EventRefs {
                project_id: Some("p1".to_string()),
                repo_id: Some("r1".to_string()),
                ..EventRefs::default()
            },
        ))
        .expect("append first");
    let seq2 = store
        .append_event(new_event(
            "second",
            2_000,
            EventRefs {
                project_id: Some("p1".to_string()),
                repo_id: Some("r2".to_string()),
                ..EventRefs::default()
            },
        ))
        .expect("append second");
    let seq3 = store
        .append_event(new_event(
            "third",
            3_000,
            EventRefs {
                project_id: Some("p1".to_string()),
                ..EventRefs::default()
            },
        ))
        .expect("append third");
    let seq4 = store
        .append_event(new_event(
            "fourth",
            4_000,
            EventRefs {
                repo_id: Some("r1".to_string()),
                task_id: Some("t1".to_string()),
                ..EventRefs::default()
            },
        ))
        .expect("append fourth");
    // A legacy-style event written without any repo reference stays NULL.
    let conn = Connection::open(&db).expect("direct open");
    conn.execute(
        "INSERT INTO events (type, actor, project_id, payload_json, created_at) \
         VALUES ('legacy', '{\"kind\":\"host\"}', 'p1', '{}', 5000)",
        [],
    )
    .expect("legacy event insert");
    drop(conn);

    assert_eq!((seq1, seq2, seq3, seq4), (1, 2, 3, 4));

    let all = store.events(&events_query()).expect("all events");
    assert_eq!(all.len(), 5);
    assert_eq!(all[0].refs.repo_id.as_deref(), Some("r1"));
    assert_eq!(all[1].refs.repo_id.as_deref(), Some("r2"));
    assert_eq!(all[2].refs.repo_id, None);
    assert_eq!(all[3].refs.repo_id.as_deref(), Some("r1"));
    assert_eq!(all[4].refs.repo_id, None);
    assert_eq!(
        all[4].created_at_ms, 5_000,
        "legacy rows decode with repo_id None"
    );

    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                repo_id: Some("r1".to_string()),
                ..events_query()
            }
        ),
        vec![1, 4]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                repo_id: Some("r2".to_string()),
                ..events_query()
            }
        ),
        vec![2]
    );
    assert!(
        seqs(
            &store,
            &EventsQuery {
                repo_id: Some("missing".to_string()),
                ..events_query()
            }
        )
        .is_empty()
    );
    // Repo filter composes with the existing filters and never matches NULL.
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                project_id: Some("p1".to_string()),
                repo_id: Some("r1".to_string()),
                ..events_query()
            }
        ),
        vec![1]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                task_id: Some("t1".to_string()),
                repo_id: Some("r1".to_string()),
                ..events_query()
            }
        ),
        vec![4]
    );
    assert_eq!(
        seqs(
            &store,
            &EventsQuery {
                project_id: Some("p1".to_string()),
                ..events_query()
            }
        ),
        vec![1, 2, 3, 5]
    );
    store.close_clean().expect("close clean");
}

#[test]
fn migration_creates_repositories_tables_checks_indexes_and_schema_version() {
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

    for table in [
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

    // events gains a nullable repo_id column and an ordered lookup index,
    // with no foreign key (ADR 0012 keeps event references plain ids).
    let mut event_stmt = conn
        .prepare("PRAGMA table_info(events)")
        .expect("events table info");
    let event_columns: Vec<(String, i64)> = event_stmt
        .query_map([], |row| Ok((row.get(1)?, row.get(3)?)))
        .expect("events columns")
        .collect::<Result<_, _>>()
        .expect("events column names");
    let repo_column = event_columns
        .iter()
        .find(|(name, _)| name == "repo_id")
        .expect("events.repo_id column");
    assert_eq!(repo_column.1, 0, "events.repo_id must be nullable");
    let event_fk_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_foreign_key_list('events')",
            [],
            |row| row.get(0),
        )
        .expect("events foreign keys");
    assert_eq!(event_fk_count, 0);

    for (index_name, table_name, expected_columns) in [
        ("idx_events_repo_seq", "events", &["repo_id", "seq"][..]),
        (
            "idx_repositories_project_created",
            "repositories",
            &["project_id", "created_at", "id"][..],
        ),
    ] {
        let owner_table: Option<String> = conn
            .query_row(
                "SELECT tbl_name FROM sqlite_master WHERE type = 'index' AND name = ?1",
                params![index_name],
                |row| row.get(0),
            )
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

    let mut repo_stmt = conn
        .prepare("PRAGMA table_info(repositories)")
        .expect("repositories table info");
    let repo_columns: Vec<(String, i64)> = repo_stmt
        .query_map([], |row| Ok((row.get(1)?, row.get(3)?)))
        .expect("repository columns")
        .collect::<Result<_, _>>()
        .expect("repository column names");
    let names: Vec<&str> = repo_columns.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, REPOSITORY_COLUMNS);
    for column in [
        "github_slug",
        "github_remote_url",
        "local_path",
        "release_branch",
    ] {
        let entry = repo_columns
            .iter()
            .find(|(name, _)| name == column)
            .unwrap_or_else(|| panic!("missing column {column}"));
        assert_eq!(entry.1, 0, "column {column} must be nullable");
    }
    for column in [
        "id",
        "project_id",
        "name",
        "kind",
        "integration_branch",
        "created_at",
        "updated_at",
    ] {
        let entry = repo_columns
            .iter()
            .find(|(name, _)| name == column)
            .unwrap_or_else(|| panic!("missing column {column}"));
        assert_eq!(entry.1, 1, "column {column} must be NOT NULL");
    }

    let project_fk: (String, String, String, String, String) = conn
        .query_row(
            "SELECT \"table\", \"from\", \"to\", on_delete, on_update \
             FROM pragma_foreign_key_list('repositories')",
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
        .expect("repositories foreign key");
    assert_eq!(project_fk.0, "projects");
    assert_eq!(project_fk.1, "project_id");
    assert_eq!(project_fk.2, "id");
    assert_eq!(project_fk.3, "RESTRICT");
    assert_eq!(project_fk.4, "RESTRICT");

    for child in [
        "repository_checks",
        "repository_required_checks",
        "repository_risky_paths",
    ] {
        let fk: (String, String, String, String, String) = conn
            .query_row(
                &format!(
                    "SELECT \"table\", \"from\", \"to\", on_delete, on_update \
                     FROM pragma_foreign_key_list('{child}')"
                ),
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
            .expect("child foreign key");
        assert_eq!(fk.0, "repositories", "child {child}");
        assert_eq!(fk.1, "repo_id", "child {child}");
        assert_eq!(fk.2, "id", "child {child}");
        assert_eq!(fk.3, "CASCADE", "child {child}");
        assert_eq!(fk.4, "RESTRICT", "child {child}");
    }

    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable foreign keys");
    conn.execute(
        "INSERT INTO projects (id, key, name, kind, autonomy, default_repo_id, \
         created_at, updated_at, curved_base_url, curved_project_key) \
         VALUES ('p1', 'ACME', 'Acme', 'standard', 'open_pr', NULL, 10, 10, NULL, NULL)",
        [],
    )
    .expect("seed project");

    let repo_insert = "INSERT INTO repositories (id, project_id, name, kind, github_slug, \
         github_remote_url, local_path, integration_branch, release_branch, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)";
    assert!(
        conn.execute(
            repo_insert,
            params![
                "r1",
                "p1",
                "acme-app",
                "local",
                Option::<String>::None,
                Option::<String>::None,
                "/home/citizen/acme-app",
                "working",
                Option::<String>::None,
                10i64,
                10i64
            ]
        )
        .is_ok()
    );
    // Duplicate (project_id, name) is refused.
    assert!(
        conn.execute(
            repo_insert,
            params![
                "r2",
                "p1",
                "acme-app",
                "local",
                Option::<String>::None,
                Option::<String>::None,
                "/home/citizen/other",
                "working",
                Option::<String>::None,
                10i64,
                10i64
            ]
        )
        .is_err()
    );
    // A second project may reuse the name.
    conn.execute(
        "INSERT INTO projects (id, key, name, kind, autonomy, default_repo_id, \
         created_at, updated_at, curved_base_url, curved_project_key) \
         VALUES ('p2', 'BETA', 'Beta', 'standard', 'open_pr', NULL, 10, 10, NULL, NULL)",
        [],
    )
    .expect("seed second project");
    assert!(
        conn.execute(
            repo_insert,
            params![
                "r3",
                "p2",
                "acme-app",
                "local",
                Option::<String>::None,
                Option::<String>::None,
                "/home/citizen/acme-app",
                "working",
                Option::<String>::None,
                10i64,
                10i64
            ]
        )
        .is_ok()
    );
    // Kind vocabulary and kind-shape: local requires local_path and forbids
    // GitHub fields; github requires both GitHub fields and forbids local_path.
    assert!(
        conn.execute(
            repo_insert,
            params![
                "r4",
                "p1",
                "other",
                "gitlab",
                Option::<String>::None,
                Option::<String>::None,
                "/home/citizen/other",
                "working",
                Option::<String>::None,
                10i64,
                10i64
            ]
        )
        .is_err()
    );
    assert!(
        conn.execute(
            repo_insert,
            params![
                "r5",
                "p1",
                "no-path",
                "local",
                Option::<String>::None,
                Option::<String>::None,
                Option::<String>::None,
                "working",
                Option::<String>::None,
                10i64,
                10i64
            ]
        )
        .is_err()
    );
    assert!(
        conn.execute(
            repo_insert,
            params![
                "r6",
                "p1",
                "mixed",
                "local",
                Some("owner/repo".to_string()),
                Option::<String>::None,
                "/home/citizen/mixed",
                "working",
                Option::<String>::None,
                10i64,
                10i64
            ]
        )
        .is_err()
    );
    assert!(
        conn.execute(
            repo_insert,
            params![
                "r7",
                "p1",
                "github-missing-url",
                "github",
                Some("owner/repo".to_string()),
                Option::<String>::None,
                Option::<String>::None,
                "working",
                Option::<String>::None,
                10i64,
                10i64
            ]
        )
        .is_err()
    );
    assert!(
        conn.execute(
            repo_insert,
            params![
                "r8",
                "p1",
                "github-with-path",
                "github",
                Some("owner/repo".to_string()),
                Some("https://github.com/owner/repo.git".to_string()),
                Some("/home/citizen/repo".to_string()),
                "working",
                Option::<String>::None,
                10i64,
                10i64
            ]
        )
        .is_err()
    );
    assert!(
        conn.execute(
            repo_insert,
            params![
                "r9",
                "p1",
                "github-ok",
                "github",
                Some("owner/repo".to_string()),
                Some("https://github.com/owner/repo.git".to_string()),
                Option::<String>::None,
                "working",
                Some("main".to_string()),
                10i64,
                10i64
            ]
        )
        .is_ok()
    );
    // Non-empty and timestamp checks.
    for (id, name, integration, release, created, updated) in [
        ("r10", "", "working", Option::<String>::None, 10i64, 10i64),
        (
            "r11",
            "   ",
            "working",
            Option::<String>::None,
            10i64,
            10i64,
        ),
        (
            "r12",
            "empty-branch",
            "",
            Option::<String>::None,
            10i64,
            10i64,
        ),
        (
            "r13",
            "empty-release",
            "working",
            Some(String::new()),
            10i64,
            10i64,
        ),
        (
            "r14",
            "negative-time",
            "working",
            Option::<String>::None,
            -1i64,
            -1i64,
        ),
        (
            "r15",
            "backwards-time",
            "working",
            Option::<String>::None,
            10i64,
            9i64,
        ),
    ] {
        assert!(
            conn.execute(
                repo_insert,
                params![
                    id,
                    "p1",
                    name,
                    "local",
                    Option::<String>::None,
                    Option::<String>::None,
                    "/home/citizen/x",
                    integration,
                    release,
                    created,
                    updated
                ]
            )
            .is_err(),
            "row {id} must be refused"
        );
    }
    // The project FK restricts deleting a Project that still owns rows.
    assert!(
        conn.execute("DELETE FROM projects WHERE id = 'p1'", [])
            .is_err()
    );

    // Policy child tables: unique names, non-empty values, ordered positions,
    // and CASCADE on repository delete.
    assert!(
        conn.execute(
            "INSERT INTO repository_checks (repo_id, position, name, command) \
             VALUES ('r1', 0, 'unit', 'cargo test')",
            []
        )
        .is_ok()
    );
    assert!(
        conn.execute(
            "INSERT INTO repository_checks (repo_id, position, name, command) \
             VALUES ('r1', 0, 'lint', 'cargo clippy')",
            []
        )
        .is_err(),
        "duplicate position"
    );
    assert!(
        conn.execute(
            "INSERT INTO repository_checks (repo_id, position, name, command) \
             VALUES ('r1', 1, 'unit', 'cargo test')",
            []
        )
        .is_err(),
        "duplicate check name"
    );
    assert!(
        conn.execute(
            "INSERT INTO repository_checks (repo_id, position, name, command) \
             VALUES ('r1', 1, '   ', 'cargo test')",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO repository_checks (repo_id, position, name, command) \
             VALUES ('r1', 1, 'lint', '   ')",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO repository_checks (repo_id, position, name, command) \
             VALUES ('r1', -1, 'lint', 'cargo clippy')",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO repository_required_checks (repo_id, position, name) \
             VALUES ('r1', 0, 'ci')",
            []
        )
        .is_ok()
    );
    assert!(
        conn.execute(
            "INSERT INTO repository_required_checks (repo_id, position, name) \
             VALUES ('r1', 1, 'ci')",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO repository_required_checks (repo_id, position, name) \
             VALUES ('r1', 1, '  ')",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO repository_risky_paths (repo_id, position, glob) \
             VALUES ('r1', 0, '.github/workflows/**')",
            []
        )
        .is_ok()
    );
    assert!(
        conn.execute(
            "INSERT INTO repository_risky_paths (repo_id, position, glob) \
             VALUES ('r1', 0, '**/migrations/**')",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "INSERT INTO repository_risky_paths (repo_id, position, glob) \
             VALUES ('r1', 1, '')",
            []
        )
        .is_err()
    );
    // Deleting the repository cascades to every policy child.
    conn.execute("DELETE FROM repositories WHERE id = 'r1'", [])
        .expect("delete repository with children");
    for child in [
        "repository_checks",
        "repository_required_checks",
        "repository_risky_paths",
    ] {
        let remaining: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM {child} WHERE repo_id = 'r1'"),
                [],
                |row| row.get(0),
            )
            .expect("child count");
        assert_eq!(remaining, 0, "{child} must cascade");
    }
}

#[test]
fn upgrades_version_11_database_adding_repositories_and_event_repo_id() {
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
            include_str!("../migrations/0011_projects.sql"),
        ] {
            conn.execute_batch(migration).expect("apply migration");
        }
        conn.execute_batch("PRAGMA user_version = 11;")
            .expect("set version");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('record_id', 'test-record')",
            [],
        )
        .expect("meta");
        conn.execute(
            "INSERT INTO projects (id, key, name, kind, autonomy, default_repo_id, \
             created_at, updated_at, curved_base_url, curved_project_key) \
             VALUES ('p1', 'ACME', 'Acme', 'standard', 'open_pr', NULL, 10, 10, NULL, NULL)",
            [],
        )
        .expect("project");
        conn.execute(
            "INSERT INTO events (type, actor, project_id, payload_json, created_at) \
             VALUES ('legacy', '{\"kind\":\"host\"}', 'p1', '{}', 10)",
            [],
        )
        .expect("legacy event");
    }

    let store = Store::open(&db).expect("open upgrades database");
    let snapshot = store.snapshot().expect("snapshot after upgrade");
    assert_eq!(snapshot.record_id, "test-record");
    assert_eq!(snapshot.projects.len(), 1);
    assert!(snapshot.projects[0].repositories.is_empty());
    store.close_clean().expect("close clean");

    let conn = Connection::open(&db).expect("direct reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, i64::from(SUPPORTED_SCHEMA_VERSION));
    let repo_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM repositories", [], |row| row.get(0))
        .expect("repositories table");
    assert_eq!(repo_count, 0);
    let legacy_repo: Option<String> = conn
        .query_row(
            "SELECT repo_id FROM events WHERE type = 'legacy'",
            [],
            |row| row.get(0),
        )
        .expect("legacy event repo id");
    assert_eq!(legacy_repo, None);
}
