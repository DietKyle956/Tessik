use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use tessik_hub::artifacts::ArtifactStore;
use tessik_store::{EventsQuery, Store};

const PAYLOAD: &[u8] = b"tessik artifact payload\n";
const PAYLOAD_SHA: &str = "5e76f73e510a3b7a8bb815d2c5d3b7c1da603a110c7fd96cfd48b32d6d070524";
const DIFFERENT_PAYLOAD: &[u8] = b"different artifact payload\n";
const DIFFERENT_SHA: &str = "ef3580015fb3baf937e93bcad6c29a4568eee52cd4019ffd7a40ddda3489586a";
const MARKER_PAYLOAD: &[u8] = b"blob-marker-9f3c2a";

struct TestHome {
    _dir: TempDir,
    home: PathBuf,
    store: Store,
    artifacts: ArtifactStore,
}

impl TestHome {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("create tempdir");
        let home = dir.path().join("home");
        tessik_hub::home::ensure_home(&home).expect("ensure home");
        let store = Store::open(&home.join("hub.db")).expect("open store");
        let artifacts = ArtifactStore::new(&home, store.clone());
        Self {
            _dir: dir,
            home,
            store,
            artifacts,
        }
    }

    fn expected_blob_path(&self, sha256: &str) -> PathBuf {
        self.home.join("artifacts").join(&sha256[..2]).join(sha256)
    }
}

#[test]
fn put_stores_blob_at_content_addressed_path_with_metadata() {
    let test = TestHome::new();
    let created_at_ms = 1_700_000_000_123;

    let artifact = test
        .artifacts
        .put(PAYLOAD, "text/plain", "report.txt", created_at_ms)
        .expect("put artifact");

    assert!(!artifact.id.is_empty());
    assert_eq!(artifact.sha256, PAYLOAD_SHA);
    assert_eq!(artifact.byte_size, PAYLOAD.len() as i64);
    assert_eq!(artifact.media_type, "text/plain");
    assert_eq!(artifact.original_filename, "report.txt");
    assert_eq!(artifact.created_at_ms, created_at_ms);

    assert_eq!(test.artifacts.artifacts_dir(), test.home.join("artifacts"));
    let blob_path = test.artifacts.blob_path(PAYLOAD_SHA);
    assert_eq!(blob_path, test.expected_blob_path(PAYLOAD_SHA));
    assert_eq!(fs::read(&blob_path).expect("read blob"), PAYLOAD);
    assert_eq!(
        test.artifacts
            .read_by_id(&artifact.id)
            .expect("read artifact"),
        PAYLOAD
    );
    let stored = test
        .store
        .artifact_by_id(&artifact.id)
        .expect("read metadata")
        .expect("metadata present");
    assert_eq!(stored, artifact);
}

#[cfg(unix)]
#[test]
fn put_enforces_owner_only_directory_and_blob_modes() {
    use std::os::unix::fs::PermissionsExt;

    let test = TestHome::new();
    let artifact = test
        .artifacts
        .put(PAYLOAD, "text/plain", "report.txt", 1)
        .expect("put artifact");

    let mode_of = |path: &std::path::Path| {
        fs::symlink_metadata(path)
            .expect("stat path")
            .permissions()
            .mode()
            & 0o777
    };
    let artifacts_dir = test.home.join("artifacts");
    let prefix_dir = artifacts_dir.join(&artifact.sha256[..2]);
    let blob_path = test.expected_blob_path(&artifact.sha256);

    assert_eq!(mode_of(&artifacts_dir), 0o700);
    assert_eq!(mode_of(&prefix_dir), 0o700);
    assert_eq!(mode_of(&blob_path), 0o600);
    assert_eq!(
        fs::read_dir(&prefix_dir).expect("read prefix dir").count(),
        1,
        "only the installed blob remains in the prefix dir"
    );
}

#[test]
fn identical_content_deduplicates_and_different_content_creates_distinct_artifacts() {
    let test = TestHome::new();
    let first = test
        .artifacts
        .put(PAYLOAD, "text/plain", "first.txt", 100)
        .expect("put first");
    let second = test
        .artifacts
        .put(PAYLOAD, "application/octet-stream", "second.bin", 200)
        .expect("put duplicate");

    assert_eq!(second, first);
    assert_eq!(
        test.store
            .artifact_by_sha256(PAYLOAD_SHA)
            .expect("read metadata by sha"),
        Some(first.clone())
    );
    assert_eq!(
        test.artifacts.read_by_id(&first.id).expect("read first"),
        PAYLOAD
    );
    assert_eq!(
        test.artifacts.read_by_id(&second.id).expect("read second"),
        PAYLOAD
    );
    let prefix_dir = test.home.join("artifacts").join(&PAYLOAD_SHA[..2]);
    assert_eq!(
        fs::read_dir(&prefix_dir).expect("read prefix dir").count(),
        1,
        "deduplication leaves one blob"
    );

    let different = test
        .artifacts
        .put(DIFFERENT_PAYLOAD, "text/plain", "different.txt", 300)
        .expect("put different");
    assert_ne!(different.id, first.id);
    assert_eq!(different.sha256, DIFFERENT_SHA);
    assert_eq!(
        fs::read(test.expected_blob_path(DIFFERENT_SHA)).expect("read different blob"),
        DIFFERENT_PAYLOAD
    );
    assert_eq!(
        test.artifacts
            .read_by_id(&first.id)
            .expect("read first after second content"),
        PAYLOAD
    );
    assert_eq!(
        test.artifacts
            .read_by_id(&different.id)
            .expect("read different"),
        DIFFERENT_PAYLOAD
    );
}

#[test]
fn invalid_input_is_rejected_before_touching_disk() {
    use tessik_hub::error::HubError;

    let test = TestHome::new();
    let cases: [(&[u8], &str, &str, i64); 3] = [
        (PAYLOAD, "", "report.txt", 1),
        (PAYLOAD, "text/plain", "", 1),
        (PAYLOAD, "text/plain", "report.txt", -1),
    ];
    for (bytes, media_type, filename, created_at_ms) in cases {
        let err = test
            .artifacts
            .put(bytes, media_type, filename, created_at_ms)
            .expect_err("invalid input must fail");
        assert!(
            matches!(err, HubError::ArtifactInvalid(_)),
            "unexpected error: {err:?}"
        );
        let message = err.to_string();
        assert!(!message.contains(&test.home.to_string_lossy().to_string()));
        assert_eq!(err.code(), "artifact_invalid");
    }
    assert!(!test.home.join("artifacts").exists());
    assert_eq!(
        test.store
            .artifact_by_sha256(PAYLOAD_SHA)
            .expect("read metadata"),
        None
    );
}

#[test]
fn failed_write_leaves_no_metadata_or_temp_files_and_missing_read_is_typed() {
    use tessik_hub::error::HubError;

    let test = TestHome::new();
    let artifacts_dir = test.home.join("artifacts");
    fs::create_dir(&artifacts_dir).expect("create artifacts dir");
    let prefix_file = artifacts_dir.join(&PAYLOAD_SHA[..2]);
    fs::write(&prefix_file, b"not a directory").expect("write prefix file");

    let err = test
        .artifacts
        .put(PAYLOAD, "text/plain", "report.txt", 10)
        .expect_err("prefix file must fail the write");
    assert!(
        matches!(err, HubError::ArtifactUnsafePath),
        "unexpected error: {err:?}"
    );
    let message = err.to_string();
    assert!(!message.contains(&test.home.to_string_lossy().to_string()));
    assert_eq!(
        test.store
            .artifact_by_sha256(PAYLOAD_SHA)
            .expect("read metadata"),
        None
    );
    let entries: Vec<_> = fs::read_dir(&artifacts_dir)
        .expect("read artifacts dir")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(
        entries,
        vec![prefix_file.file_name().unwrap().to_os_string()]
    );

    let missing = test
        .artifacts
        .read_by_id("missing-artifact")
        .expect_err("missing artifact must fail");
    assert!(
        matches!(missing, HubError::ArtifactNotFound(_)),
        "unexpected error: {missing:?}"
    );
    assert_eq!(missing.code(), "artifact_not_found");
    assert!(
        !missing
            .to_string()
            .contains(&test.home.to_string_lossy().to_string())
    );
}

#[test]
fn existing_metadata_missing_blob_self_heals_without_new_metadata() {
    let test = TestHome::new();
    let first = test
        .artifacts
        .put(PAYLOAD, "text/plain", "report.txt", 10)
        .expect("put first");
    let blob_path = test.expected_blob_path(PAYLOAD_SHA);
    fs::remove_file(&blob_path).expect("remove blob");
    assert!(!blob_path.exists());

    let healed = test
        .artifacts
        .put(PAYLOAD, "application/octet-stream", "other.bin", 20)
        .expect("self-heal duplicate");
    assert_eq!(healed, first);
    assert_eq!(fs::read(&blob_path).expect("read healed blob"), PAYLOAD);
    assert_eq!(
        test.artifacts.read_by_id(&first.id).expect("read healed"),
        PAYLOAD
    );
    assert_eq!(
        test.store
            .artifact_by_sha256(PAYLOAD_SHA)
            .expect("read metadata"),
        Some(first)
    );
}

#[test]
fn existing_blob_with_different_bytes_is_not_overwritten() {
    use tessik_hub::error::HubError;

    let test = TestHome::new();
    let artifact = test
        .artifacts
        .put(PAYLOAD, "text/plain", "report.txt", 10)
        .expect("put first");
    let blob_path = test.expected_blob_path(PAYLOAD_SHA);
    fs::write(&blob_path, DIFFERENT_PAYLOAD).expect("tamper blob");

    let err = test
        .artifacts
        .put(PAYLOAD, "text/plain", "report.txt", 20)
        .expect_err("differing existing blob must refuse");
    assert!(
        matches!(err, HubError::ArtifactConflict(_)),
        "unexpected error: {err:?}"
    );
    assert_eq!(err.code(), "artifact_conflict");
    assert_eq!(
        fs::read(&blob_path).expect("read tampered blob"),
        DIFFERENT_PAYLOAD
    );
    assert_eq!(
        test.store
            .artifact_by_sha256(PAYLOAD_SHA)
            .expect("read metadata"),
        Some(artifact)
    );
}

#[test]
fn read_by_id_rejects_missing_or_mismatched_blob() {
    use tessik_hub::error::HubError;

    let test = TestHome::new();
    let artifact = test
        .artifacts
        .put(PAYLOAD, "text/plain", "report.txt", 10)
        .expect("put artifact");
    let blob_path = test.expected_blob_path(PAYLOAD_SHA);
    fs::write(&blob_path, DIFFERENT_PAYLOAD).expect("tamper blob");

    let corrupt = test
        .artifacts
        .read_by_id(&artifact.id)
        .expect_err("digest mismatch must fail");
    assert!(
        matches!(corrupt, HubError::ArtifactCorrupt(_)),
        "unexpected error: {corrupt:?}"
    );
    assert_eq!(corrupt.code(), "artifact_corrupt");
    assert!(
        !corrupt
            .to_string()
            .contains(&test.home.to_string_lossy().to_string())
    );

    fs::remove_file(&blob_path).expect("remove blob");
    let missing_blob = test
        .artifacts
        .read_by_id(&artifact.id)
        .expect_err("missing blob must fail");
    assert!(
        matches!(missing_blob, HubError::ArtifactNotFound(_)),
        "unexpected error: {missing_blob:?}"
    );
    assert_eq!(missing_blob.code(), "artifact_not_found");
}

#[test]
fn existing_final_blob_with_different_bytes_is_not_overwritten() {
    use tessik_hub::error::HubError;

    let test = TestHome::new();
    let prefix_dir = test.home.join("artifacts").join(&PAYLOAD_SHA[..2]);
    fs::create_dir_all(&prefix_dir).expect("create prefix dir");
    let blob_path = test.expected_blob_path(PAYLOAD_SHA);
    fs::write(&blob_path, DIFFERENT_PAYLOAD).expect("write orphan blob");

    let err = test
        .artifacts
        .put(PAYLOAD, "text/plain", "report.txt", 10)
        .expect_err("differing orphan blob must refuse");
    assert!(
        matches!(err, HubError::ArtifactConflict(_)),
        "unexpected error: {err:?}"
    );
    assert_eq!(
        fs::read(&blob_path).expect("read orphan blob"),
        DIFFERENT_PAYLOAD
    );
    assert_eq!(
        test.store
            .artifact_by_sha256(PAYLOAD_SHA)
            .expect("read metadata"),
        None
    );
}

#[cfg(unix)]
#[test]
fn existing_matching_blob_is_reused_without_replacing_it() {
    use std::os::unix::fs::MetadataExt;

    let test = TestHome::new();
    let prefix_dir = test.home.join("artifacts").join(&PAYLOAD_SHA[..2]);
    fs::create_dir_all(&prefix_dir).expect("create prefix dir");
    let blob_path = test.expected_blob_path(PAYLOAD_SHA);
    fs::write(&blob_path, PAYLOAD).expect("write orphan blob");
    let before_inode = fs::metadata(&blob_path).expect("stat blob").ino();

    let artifact = test
        .artifacts
        .put(PAYLOAD, "text/plain", "report.txt", 10)
        .expect("put over matching blob");
    assert_eq!(artifact.sha256, PAYLOAD_SHA);
    let after_inode = fs::metadata(&blob_path).expect("stat blob").ino();
    assert_eq!(before_inode, after_inode);
    assert_eq!(fs::read(&blob_path).expect("read blob"), PAYLOAD);
    assert_eq!(
        fs::read_dir(&prefix_dir).expect("read prefix dir").count(),
        1
    );
}

#[test]
fn blobs_are_never_inlined_in_sqlite_or_events() {
    let test = TestHome::new();
    let artifact = test
        .artifacts
        .put(MARKER_PAYLOAD, "application/octet-stream", "marker.bin", 10)
        .expect("put marker artifact");

    let events = test
        .store
        .events(&EventsQuery {
            limit: 100,
            ..EventsQuery::default()
        })
        .expect("read events");
    assert!(events.is_empty(), "artifact writes emit no events");
    assert_eq!(artifact.byte_size, MARKER_PAYLOAD.len() as i64);
    assert_eq!(
        fs::read(test.expected_blob_path(&artifact.sha256)).expect("read blob"),
        MARKER_PAYLOAD
    );

    let needle = b"blob-marker-9f3c2a";
    for name in ["hub.db", "hub.db-wal", "hub.db-shm"] {
        let path = test.home.join(name);
        if !path.exists() {
            continue;
        }
        let bytes = fs::read(&path).expect("read database file");
        assert!(
            !bytes.windows(needle.len()).any(|window| window == needle),
            "{name} must not contain artifact bytes"
        );
    }
}

#[test]
fn concurrent_identical_puts_deduplicate_to_one_artifact() {
    use std::sync::{Arc, Barrier};

    let test = TestHome::new();
    let threads = 8;
    let barrier = Arc::new(Barrier::new(threads));
    let results = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for index in 0..threads {
            let artifacts = test.artifacts.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(scope.spawn(move || {
                barrier.wait();
                artifacts.put(
                    PAYLOAD,
                    "text/plain",
                    &format!("report-{index}.txt"),
                    100 + index as i64,
                )
            }));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().expect("join putter"))
            .collect::<Vec<_>>()
    });

    let mut ids = std::collections::BTreeSet::new();
    for result in results {
        let artifact = result.expect("concurrent put succeeds");
        assert_eq!(artifact.sha256, PAYLOAD_SHA);
        ids.insert(artifact.id);
    }
    assert_eq!(ids.len(), 1, "all concurrent puts share one artifact id");
    let id = ids.into_iter().next().expect("artifact id");
    assert_eq!(
        test.artifacts.read_by_id(&id).expect("read artifact"),
        PAYLOAD
    );
    let prefix_dir = test.home.join("artifacts").join(&PAYLOAD_SHA[..2]);
    let entries: Vec<_> = fs::read_dir(&prefix_dir)
        .expect("read prefix dir")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(entries, vec![std::ffi::OsString::from(PAYLOAD_SHA)]);
}

#[cfg(unix)]
#[test]
fn symlinked_artifact_paths_fail_closed() {
    use std::os::unix::fs::symlink;
    use tessik_hub::error::HubError;

    let test = TestHome::new();
    let target_dir = test._dir.path().join("elsewhere");
    fs::create_dir(&target_dir).expect("create target dir");
    symlink(&target_dir, test.home.join("artifacts")).expect("symlink artifacts dir");
    let err = test
        .artifacts
        .put(PAYLOAD, "text/plain", "report.txt", 10)
        .expect_err("symlinked artifacts dir must fail");
    assert!(
        matches!(err, HubError::ArtifactUnsafePath),
        "unexpected error: {err:?}"
    );
    assert_eq!(
        fs::read_dir(&target_dir).expect("read target dir").count(),
        0
    );
    assert_eq!(
        test.store
            .artifact_by_sha256(PAYLOAD_SHA)
            .expect("read metadata"),
        None
    );
}

#[cfg(unix)]
#[test]
fn symlinked_existing_blob_fails_closed_and_does_not_touch_target() {
    use std::os::unix::fs::symlink;
    use tessik_hub::error::HubError;

    let test = TestHome::new();
    let prefix_dir = test.home.join("artifacts").join(&PAYLOAD_SHA[..2]);
    fs::create_dir_all(&prefix_dir).expect("create prefix dir");
    let target = test._dir.path().join("target.bin");
    fs::write(&target, PAYLOAD).expect("write target");
    let blob_path = test.expected_blob_path(PAYLOAD_SHA);
    symlink(&target, &blob_path).expect("symlink blob");

    let err = test
        .artifacts
        .put(PAYLOAD, "text/plain", "report.txt", 10)
        .expect_err("symlinked blob must fail");
    assert!(
        matches!(err, HubError::ArtifactUnsafePath),
        "unexpected error: {err:?}"
    );
    assert_eq!(fs::read(&target).expect("read target"), PAYLOAD);
    assert_eq!(
        test.store
            .artifact_by_sha256(PAYLOAD_SHA)
            .expect("read metadata"),
        None
    );
}
