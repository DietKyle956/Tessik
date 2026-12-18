use tempfile::tempdir;
use tessik_core::{ArtifactLink, NewArtifact};
use tessik_store::{Store, StoreError};

fn sha256(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn new_artifact(sha256: &str, created_at_ms: i64) -> NewArtifact {
    NewArtifact {
        id: format!("artifact-{}", &sha256[..8]),
        sha256: sha256.to_string(),
        byte_size: 42,
        media_type: "image/png".to_string(),
        original_filename: "screenshot.png".to_string(),
        created_at_ms,
    }
}

#[test]
fn insert_and_read_artifact_roundtrip_with_conflicts_and_validation() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let input = new_artifact(&sha256('a'), 1_700_000_000_000);
    let stored = store
        .insert_artifact(input.clone())
        .expect("insert artifact");
    assert_eq!(stored.id, input.id);
    assert_eq!(stored.sha256, input.sha256);
    assert_eq!(stored.byte_size, 42);
    assert_eq!(stored.media_type, "image/png");
    assert_eq!(stored.original_filename, "screenshot.png");
    assert_eq!(stored.created_at_ms, 1_700_000_000_000);

    assert_eq!(
        store.artifact_by_id(&stored.id).expect("read by id"),
        Some(stored.clone())
    );
    assert_eq!(
        store
            .artifact_by_sha256(&stored.sha256)
            .expect("read by sha256"),
        Some(stored.clone())
    );
    assert_eq!(
        store.artifact_by_id("missing-id").expect("missing by id"),
        None
    );
    assert_eq!(
        store
            .artifact_by_sha256(&sha256('f'))
            .expect("missing by sha256"),
        None
    );

    let duplicate = new_artifact(&sha256('a'), 1_700_000_000_001);
    assert!(matches!(
        store.insert_artifact(duplicate),
        Err(StoreError::Conflict)
    ));
    assert_eq!(
        store
            .artifact_by_sha256(&sha256('a'))
            .expect("read after conflict"),
        Some(stored)
    );

    let valid_sha = sha256('b');
    let mut negative_size = new_artifact(&valid_sha, 100);
    negative_size.byte_size = -1;
    assert!(matches!(
        store.insert_artifact(negative_size),
        Err(StoreError::InvalidInput(_))
    ));
    assert_eq!(
        store
            .artifact_by_sha256(&valid_sha)
            .expect("read after invalid input"),
        None
    );

    for invalid in [
        NewArtifact {
            id: String::new(),
            ..new_artifact(&valid_sha, 100)
        },
        NewArtifact {
            sha256: "a".repeat(63),
            ..new_artifact(&valid_sha, 100)
        },
        NewArtifact {
            sha256: "A".repeat(64),
            ..new_artifact(&valid_sha, 100)
        },
        NewArtifact {
            sha256: "g".repeat(64),
            ..new_artifact(&valid_sha, 100)
        },
        NewArtifact {
            media_type: String::new(),
            ..new_artifact(&valid_sha, 100)
        },
        NewArtifact {
            original_filename: String::new(),
            ..new_artifact(&valid_sha, 100)
        },
        new_artifact(&valid_sha, -1),
    ] {
        assert!(matches!(
            store.insert_artifact(invalid),
            Err(StoreError::InvalidInput(_))
        ));
    }
    assert_eq!(
        store
            .artifact_by_sha256(&valid_sha)
            .expect("read after invalid inputs"),
        None
    );

    store.close_clean().expect("close clean");
}

fn link(artifact_id: &str, owner_type: &str, owner_id: &str, role: &str) -> ArtifactLink {
    ArtifactLink {
        artifact_id: artifact_id.to_string(),
        owner_type: owner_type.to_string(),
        owner_id: owner_id.to_string(),
        role: role.to_string(),
    }
}

#[test]
fn artifact_links_persist_in_deterministic_order_and_report_conflicts() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let artifact = store
        .insert_artifact(new_artifact(&sha256('c'), 10))
        .expect("insert artifact");

    let task_t2 = link(&artifact.id, "task", "t2", "evidence");
    let task_t1_report = link(&artifact.id, "task", "t1", "report");
    let task_t1_attachment = link(&artifact.id, "task", "t1", "attachment");
    let drone_d1 = link(&artifact.id, "drone", "d1", "evidence");

    store.link_artifact(task_t2.clone()).expect("link t2");
    store
        .link_artifact(task_t1_report.clone())
        .expect("link report");
    store
        .link_artifact(task_t1_attachment.clone())
        .expect("link attachment");
    store.link_artifact(drone_d1.clone()).expect("link drone");

    assert_eq!(
        store.artifact_links(&artifact.id).expect("links"),
        vec![
            drone_d1.clone(),
            task_t1_attachment.clone(),
            task_t1_report.clone(),
            task_t2.clone()
        ]
    );

    assert!(matches!(
        store.link_artifact(task_t2.clone()),
        Err(StoreError::Conflict)
    ));
    assert!(matches!(
        store.link_artifact(link("missing-artifact", "task", "t1", "evidence")),
        Err(StoreError::Conflict)
    ));

    for invalid in [
        link("", "task", "t1", "evidence"),
        link(&artifact.id, "", "t1", "evidence"),
        link(&artifact.id, "task", "", "evidence"),
        link(&artifact.id, "task", "t1", ""),
    ] {
        assert!(matches!(
            store.link_artifact(invalid),
            Err(StoreError::InvalidInput(_))
        ));
    }
    assert_eq!(
        store
            .artifact_links(&artifact.id)
            .expect("links after invalid"),
        vec![drone_d1, task_t1_attachment, task_t1_report, task_t2]
    );

    store.close_clean().expect("close clean");
}

#[test]
fn unreferenced_artifacts_before_uses_strict_cutoff_and_excludes_linked() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let early = store
        .insert_artifact(new_artifact(&sha256('1'), 100))
        .expect("insert early");
    let linked = store
        .insert_artifact(new_artifact(&sha256('2'), 150))
        .expect("insert linked");
    let tie_a = store
        .insert_artifact(new_artifact(&sha256('3'), 200))
        .expect("insert tie a");
    let tie_b = store
        .insert_artifact(new_artifact(&sha256('4'), 200))
        .expect("insert tie b");
    let at_cutoff = store
        .insert_artifact(new_artifact(&sha256('5'), 300))
        .expect("insert at cutoff");
    let late = store
        .insert_artifact(new_artifact(&sha256('6'), 301))
        .expect("insert late");

    store
        .link_artifact(link(&linked.id, "task", "t1", "evidence"))
        .expect("link artifact");

    let before_cutoff = store
        .unreferenced_artifacts_before(300)
        .expect("unreferenced before 300");
    let ids: Vec<&str> = before_cutoff
        .iter()
        .map(|artifact| artifact.id.as_str())
        .collect();
    assert_eq!(before_cutoff.len(), 3);
    assert_eq!(before_cutoff[0], early);
    let mut tied_ids = [tie_a.id.as_str(), tie_b.id.as_str()];
    tied_ids.sort_unstable();
    assert_eq!(ids[1..], tied_ids[..]);
    assert!(!ids.contains(&linked.id.as_str()));
    assert!(!ids.contains(&at_cutoff.id.as_str()));
    assert!(!ids.contains(&late.id.as_str()));

    assert!(
        store
            .unreferenced_artifacts_before(0)
            .expect("before 0")
            .is_empty()
    );
    assert_eq!(
        store
            .unreferenced_artifacts_before(101)
            .expect("before 101"),
        vec![early.clone()]
    );
    assert_eq!(
        store
            .unreferenced_artifacts_before(150)
            .expect("before 150"),
        vec![early.clone()],
    );
    assert_eq!(
        store
            .unreferenced_artifacts_before(i64::MAX)
            .expect("before max")
            .into_iter()
            .map(|artifact| artifact.id)
            .collect::<Vec<_>>(),
        before_cutoff
            .into_iter()
            .map(|artifact| artifact.id)
            .chain([at_cutoff.id, late.id])
            .collect::<Vec<_>>()
    );

    store.close_clean().expect("close clean");
}

#[test]
fn delete_artifact_removes_only_unreferenced_metadata() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let unlinked = store
        .insert_artifact(new_artifact(&sha256('7'), 10))
        .expect("insert unlinked");
    let linked = store
        .insert_artifact(new_artifact(&sha256('8'), 20))
        .expect("insert linked");
    let linked_row = link(&linked.id, "task", "t1", "evidence");
    store
        .link_artifact(linked_row.clone())
        .expect("link artifact");

    assert!(!store.delete_artifact("missing-id").expect("delete missing"));
    assert!(!store.delete_artifact(&linked.id).expect("delete linked"));

    assert_eq!(
        store
            .artifact_by_id(&linked.id)
            .expect("linked still exists"),
        Some(linked.clone())
    );
    assert_eq!(
        store.artifact_links(&linked.id).expect("linked links"),
        vec![linked_row]
    );

    assert!(
        store
            .delete_artifact(&unlinked.id)
            .expect("delete unlinked")
    );
    assert_eq!(
        store
            .artifact_by_id(&unlinked.id)
            .expect("deleted artifact by id"),
        None
    );
    assert_eq!(
        store
            .artifact_by_sha256(&unlinked.sha256)
            .expect("deleted artifact by sha"),
        None
    );
    assert!(!store.delete_artifact(&unlinked.id).expect("delete twice"));

    store.close_clean().expect("close clean");
}

#[test]
fn closed_store_refuses_artifact_operations_and_errors_stay_sanitized() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("hub.db");
    let store = Store::open(&db).expect("open store");

    let artifact = store
        .insert_artifact(new_artifact(&sha256('9'), 10))
        .expect("insert artifact");
    store
        .link_artifact(link(&artifact.id, "task", "t1", "evidence"))
        .expect("link artifact");

    let conflict = store
        .insert_artifact(new_artifact(&sha256('9'), 11))
        .expect_err("duplicate sha256 conflicts");
    assert!(matches!(conflict, StoreError::Conflict));
    let message = conflict.to_string();
    assert!(!message.contains('/'));
    assert!(!message.contains("SELECT"));
    assert!(!message.contains("INSERT"));
    assert!(!message.contains("artifact"));

    let invalid = store
        .insert_artifact(NewArtifact {
            media_type: String::new(),
            ..new_artifact(&sha256('a'), 10)
        })
        .expect_err("invalid input refused");
    let message = invalid.to_string();
    assert!(!message.contains('/'));
    assert!(!message.contains("SELECT"));
    assert!(!message.contains("INSERT"));

    store.close_clean().expect("close clean");

    assert!(matches!(
        store.insert_artifact(new_artifact(&sha256('b'), 20)),
        Err(StoreError::Closed)
    ));
    assert!(matches!(
        store.artifact_by_id(&artifact.id),
        Err(StoreError::Closed)
    ));
    assert!(matches!(
        store.artifact_by_sha256(&artifact.sha256),
        Err(StoreError::Closed)
    ));
    assert!(matches!(
        store.link_artifact(link(&artifact.id, "task", "t2", "evidence")),
        Err(StoreError::Closed)
    ));
    assert!(matches!(
        store.artifact_links(&artifact.id),
        Err(StoreError::Closed)
    ));
    assert!(matches!(
        store.unreferenced_artifacts_before(100),
        Err(StoreError::Closed)
    ));
    assert!(matches!(
        store.delete_artifact(&artifact.id),
        Err(StoreError::Closed)
    ));
}
