//! Integration tests for `xtask::omp_probe` and `xtask::omp_manifest` library
//! APIs: strict probe output verification, fail-closed manifest handling,
//! capability recording order, atomic output writing, bad-override refusal,
//! clean skip behavior, and the opt-in gate helper.
//!
//! Tests that spawn the `xtask` binary or a real OMP binary live in
//! `omp_probe_smoke.rs`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
#[cfg(unix)]
use sha2::{Digest, Sha256};
use tessik_agent::omp::{
    CONTRACT_PROBE_DEFAULT_MODEL_IDS, CONTRACT_PROBE_PROMPT, CONTRACT_PROBE_STEER_MESSAGE,
    ContractProbeError, ContractProbeOutputError, ContractProbeReport, ContractProbeSkipReason,
    OmpBinaryError, OmpManifest, OmpManifestError, current_target, load_manifest_file,
    serialize_contract_probe_report, verify_contract_probe_output,
};
use xtask::omp_manifest::{
    BinaryStatus, OmpManifestCheckError, record_probed_capability, verify_manifest,
};
use xtask::omp_probe::{
    OmpProbeError, OmpProbeOutcome, ProbeOptions, complete_probe, complete_probe_with_output,
    opt_in_enabled, run_probe, verify_output_file, write_probe_output,
};

const MANIFEST_RELATIVE_PATH: &str = "resources/omp/manifest.json";

const TARGET_ASSETS: [(&str, &str); 5] = [
    ("aarch64-apple-darwin", "omp-darwin-arm64"),
    ("aarch64-unknown-linux-gnu", "omp-linux-arm64"),
    ("x86_64-apple-darwin", "omp-darwin-x64"),
    ("x86_64-pc-windows-msvc", "omp-windows-x64.exe"),
    ("x86_64-unknown-linux-gnu", "omp-linux-x64"),
];

fn hash(fill: char) -> String {
    std::iter::repeat_n(fill, 64).collect()
}

#[cfg(unix)]
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn valid_manifest_value(native_mid_turn_steering: bool) -> Value {
    let mut targets = serde_json::Map::new();
    for (target, asset) in TARGET_ASSETS {
        targets.insert(
            target.to_string(),
            json!({
                "url": format!("https://example.test/v18.12.6/{asset}"),
                "sha256": hash('a'),
            }),
        );
    }
    json!({
        "version": "18.12.6",
        "protocol": 1,
        "targets": Value::Object(targets),
        "capabilities": {
            "native_mid_turn_steering": native_mid_turn_steering,
        },
    })
}

fn render_value(value: &Value) -> String {
    let mut rendered = serde_json::to_string_pretty(value).expect("serialize fixture");
    rendered.push('\n');
    rendered
}

fn manifest_path(root: &Path) -> PathBuf {
    root.join(MANIFEST_RELATIVE_PATH)
}

fn write_manifest(root: &Path, value: &Value) {
    let path = manifest_path(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create manifest directory");
    }
    fs::write(&path, render_value(value)).expect("write manifest fixture");
}

fn manifest_repo(native_mid_turn_steering: bool) -> tempfile::TempDir {
    let repo = tempfile::tempdir().expect("create tempdir");
    write_manifest(repo.path(), &valid_manifest_value(native_mid_turn_steering));
    repo
}

fn valid_report() -> ContractProbeReport {
    verify_contract_probe_output(&valid_report_json().to_string()).expect("valid probe report")
}

fn false_steering_report_json() -> Value {
    json!({
        "manifestSha256": "a".repeat(64),
        "ompVersion": "18.12.6",
        "protocol": 2,
        "capabilities": {"nativeMidTurnSteering": false},
        "verifiedDefaultModels": CONTRACT_PROBE_DEFAULT_MODEL_IDS,
        "events": [
            {
                "type": "user_message",
                "content": {
                    "messageId": "u1",
                    "text": CONTRACT_PROBE_PROMPT,
                    "steering": false,
                },
            },
            {
                "type": "assistant_message",
                "content": {
                    "messageId": "a1",
                    "blocks": [{"type": "text", "content": {"text": "ok"}}],
                    "stopReason": "stop",
                },
            },
        ],
    })
}

fn valid_report_json() -> Value {
    json!({
        "manifestSha256": "a".repeat(64),
        "ompVersion": "18.12.6",
        "protocol": 2,
        "capabilities": {"nativeMidTurnSteering": true},
        "verifiedDefaultModels": CONTRACT_PROBE_DEFAULT_MODEL_IDS,
        "events": [
            {
                "type": "user_message",
                "content": {
                    "messageId": "u1",
                    "text": CONTRACT_PROBE_PROMPT,
                    "steering": false,
                },
            },
            {
                "type": "steering_updated",
                "content": {
                    "queuedSteering": 1,
                    "queuedFollowUp": 0,
                    "liveSteered": 0,
                },
            },
            {
                "type": "assistant_message",
                "content": {
                    "messageId": "a1",
                    "blocks": [{"type": "text", "content": {"text": "ok"}}],
                    "stopReason": "stop",
                },
            },
            {
                "type": "user_message",
                "content": {
                    "messageId": "u2",
                    "text": CONTRACT_PROBE_STEER_MESSAGE,
                    "steering": true,
                },
            },
            {
                "type": "assistant_message",
                "content": {
                    "messageId": "a2",
                    "blocks": [{"type": "text", "content": {"text": "steered"}}],
                    "stopReason": "stop",
                },
            },
        ],
    })
}

#[test]
fn omp_probe_options_default_to_recording() {
    let root = Path::new(".");
    assert!(ProbeOptions::new(root).record);
    assert!(!ProbeOptions::new(root).with_record(false).record);
    assert!(ProbeOptions::new(root).with_record(true).record);
}

#[test]
fn complete_probe_verifies_output_and_records_only_capability() {
    let repo = manifest_repo(false);
    let root = repo.path();
    let before = fs::read(manifest_path(root)).expect("read manifest before");
    let loaded_before = load_manifest_file(&manifest_path(root)).expect("load manifest before");
    let report = valid_report();

    let not_recorded = complete_probe(root, &report, false).expect("complete without record");
    assert_eq!(not_recorded.report, report);
    assert!(not_recorded.manifest.is_none());
    assert_eq!(
        verify_contract_probe_output(&not_recorded.serialized).expect("serialized verifies"),
        report
    );
    assert_eq!(
        fs::read(manifest_path(root)).expect("read manifest after"),
        before,
        "record=false must not touch the manifest"
    );

    let recorded = complete_probe(root, &report, true).expect("complete with record");
    assert_eq!(recorded.report, report);
    assert!(recorded.manifest.is_some());
    assert_eq!(
        verify_contract_probe_output(&recorded.serialized).expect("serialized verifies"),
        report
    );

    let loaded_after = load_manifest_file(&manifest_path(root)).expect("load manifest after");
    assert!(loaded_after.manifest.capabilities.native_mid_turn_steering);
    assert_eq!(
        loaded_after.manifest.version,
        loaded_before.manifest.version
    );
    assert_eq!(
        loaded_after.manifest.protocol,
        loaded_before.manifest.protocol
    );
    assert_eq!(
        loaded_after.manifest.targets,
        loaded_before.manifest.targets
    );
    let verified = verify_manifest(root).expect("verify manifest after recording");
    assert!(verified.native_mid_turn_steering);
    assert!(
        verified
            .targets
            .iter()
            .all(|target| matches!(target.binary, BinaryStatus::Absent { .. }))
    );

    let false_report = verify_contract_probe_output(&false_steering_report_json().to_string())
        .expect("valid false-steering report");
    let recorded_false = complete_probe(root, &false_report, true).expect("record false");
    assert!(
        !recorded_false
            .manifest
            .expect("manifest report")
            .native_mid_turn_steering
    );
    let loaded_false = load_manifest_file(&manifest_path(root)).expect("load false manifest");
    assert!(!loaded_false.manifest.capabilities.native_mid_turn_steering);
}

#[test]
fn complete_probe_rejects_invalid_output_and_bad_manifests_before_mutation() {
    let repo = manifest_repo(true);
    let root = repo.path();
    let before = fs::read(manifest_path(root)).expect("read manifest before");

    let mut inconsistent = valid_report();
    inconsistent.capabilities.native_mid_turn_steering = false;
    let error = complete_probe(root, &inconsistent, true).expect_err("inconsistent report");
    assert!(matches!(
        error,
        OmpProbeError::Output(ContractProbeOutputError::InconsistentSteeringEvidence)
    ));
    assert_eq!(
        fs::read(manifest_path(root)).expect("manifest unchanged"),
        before
    );

    let mut missing_events = valid_report();
    missing_events.events.clear();
    let error = complete_probe(root, &missing_events, true).expect_err("missing events");
    assert!(matches!(
        error,
        OmpProbeError::Output(ContractProbeOutputError::MissingRequiredEvent(
            "user_message"
        ))
    ));
    assert_eq!(
        fs::read(manifest_path(root)).expect("manifest unchanged"),
        before
    );

    let malformed = manifest_repo(true);
    let malformed_root = malformed.path();
    fs::write(manifest_path(malformed_root), "{ not json").expect("write malformed manifest");
    let malformed_before = fs::read(manifest_path(malformed_root)).expect("read malformed");
    let report = valid_report();
    let error = complete_probe(malformed_root, &report, true).expect_err("malformed manifest");
    match error {
        OmpProbeError::Verify(OmpManifestCheckError::Manifest(OmpManifestError::InvalidJson(
            _,
        ))) => {}
        other => panic!("expected Verify(Manifest(InvalidJson)), got {other:?}"),
    }
    assert_eq!(
        fs::read(manifest_path(malformed_root)).expect("malformed unchanged"),
        malformed_before
    );

    let missing = tempfile::tempdir().expect("tempdir");
    let error = complete_probe(missing.path(), &report, true).expect_err("missing manifest");
    match error {
        OmpProbeError::Verify(OmpManifestCheckError::Manifest(OmpManifestError::Read {
            path,
            ..
        })) => assert_eq!(path, manifest_path(missing.path())),
        other => panic!("expected Verify(Manifest(Read)), got {other:?}"),
    }
    assert!(!manifest_path(missing.path()).exists());
}

#[test]
fn complete_probe_enforces_staged_target_hash_coverage_after_recording() {
    let Some(target) = current_target() else {
        return;
    };
    let repo = manifest_repo(false);
    let root = repo.path();
    let before = fs::read(manifest_path(root)).expect("read manifest before");
    let staged_path =
        root.join("resources/omp")
            .join(target)
            .join(if target == "x86_64-pc-windows-msvc" {
                "omp.exe"
            } else {
                "omp"
            });
    fs::create_dir_all(staged_path.parent().expect("staged parent")).expect("create staged dir");
    fs::write(&staged_path, b"tampered staged binary").expect("write staged binary");

    let report = valid_report();
    let error = complete_probe(root, &report, true)
        .expect_err("staged hash mismatch must fail verification");
    match error {
        OmpProbeError::Verify(OmpManifestCheckError::ChecksumMismatch {
            target: mismatched,
            ..
        }) => assert_eq!(mismatched, target),
        other => panic!("expected Verify(ChecksumMismatch), got {other:?}"),
    }
    assert_eq!(
        fs::read(manifest_path(root)).expect("read manifest after error"),
        before,
        "pre-record verification failure must leave the manifest byte-for-byte unchanged"
    );

    let error = complete_probe(root, &report, false)
        .expect_err("record=false must still enforce staged target hash coverage");
    assert!(matches!(
        error,
        OmpProbeError::Verify(OmpManifestCheckError::ChecksumMismatch { .. })
    ));
    assert_eq!(
        fs::read(manifest_path(root)).expect("read manifest after no-record error"),
        before
    );
}

#[test]
fn complete_probe_validates_manifest_and_output_before_writing() {
    let Some(target) = current_target() else {
        return;
    };
    let report = valid_report();

    // Manifest verification fails before any output write or manifest mutation.
    let repo = manifest_repo(false);
    let root = repo.path();
    let before = fs::read(manifest_path(root)).expect("read manifest before");
    let staged_path =
        root.join("resources/omp")
            .join(target)
            .join(if target == "x86_64-pc-windows-msvc" {
                "omp.exe"
            } else {
                "omp"
            });
    fs::create_dir_all(staged_path.parent().expect("staged parent")).expect("create staged dir");
    fs::write(&staged_path, b"tampered staged binary").expect("write staged binary");
    let output_path = root.join("probe-output.json");
    let error = complete_probe_with_output(root, &report, true, Some(&output_path))
        .expect_err("staged hash mismatch must fail before writing output");
    assert!(matches!(
        error,
        OmpProbeError::Verify(OmpManifestCheckError::ChecksumMismatch { .. })
    ));
    assert_eq!(
        fs::read(manifest_path(root)).expect("manifest unchanged"),
        before
    );
    assert!(
        !output_path.exists(),
        "validation failure must not write the output file"
    );

    // Output write failure happens before manifest recording.
    let repo = manifest_repo(false);
    let root = repo.path();
    let before = fs::read(manifest_path(root)).expect("read manifest before");
    let blocked = root.join("blocked");
    fs::write(&blocked, b"regular file blocks directory creation").expect("write blocker");
    let output_path = blocked.join("probe-output.json");
    let error = complete_probe_with_output(root, &report, true, Some(&output_path))
        .expect_err("blocked output path must fail");
    match error {
        OmpProbeError::Io { operation, .. } => {
            assert_eq!(operation, "create probe output directory");
        }
        other => panic!("expected Io, got {other:?}"),
    }
    assert_eq!(
        fs::read(manifest_path(root)).expect("manifest unchanged"),
        before,
        "output write failure must leave the manifest byte-for-byte unchanged"
    );
}

#[test]
fn complete_probe_with_output_writes_output_and_honors_record_flag() {
    let report = valid_report();

    let repo = manifest_repo(false);
    let root = repo.path();
    let output_path = root.join("nested").join("probe-output.json");
    let completed = complete_probe_with_output(root, &report, true, Some(&output_path))
        .expect("complete with output and record");
    assert!(completed.manifest.is_some());
    assert_eq!(
        verify_output_file(&output_path).expect("verify written output"),
        completed.serialized
    );
    assert!(
        load_manifest_file(&manifest_path(root))
            .expect("load manifest")
            .manifest
            .capabilities
            .native_mid_turn_steering
    );

    let repo = manifest_repo(false);
    let root = repo.path();
    let before = fs::read(manifest_path(root)).expect("read manifest before");
    let output_path = root.join("dry-run-output.json");
    let completed = complete_probe_with_output(root, &report, false, Some(&output_path))
        .expect("complete with output and no record");
    assert!(completed.manifest.is_none());
    assert_eq!(
        verify_output_file(&output_path).expect("verify dry-run output"),
        completed.serialized
    );
    assert_eq!(
        fs::read(manifest_path(root)).expect("manifest unchanged"),
        before
    );
}

#[test]
fn write_probe_output_round_trips_through_strict_verifier() {
    let repo = tempfile::tempdir().expect("tempdir");
    let root = repo.path();
    let output_path = root.join("nested").join("probe-output.json");
    let report = valid_report();
    let serialized = serialize_contract_probe_report(&report).expect("serialize report");

    write_probe_output(&output_path, &serialized).expect("write probe output");
    let on_disk = fs::read_to_string(&output_path).expect("read probe output");
    assert_eq!(
        verify_contract_probe_output(&on_disk).expect("verify on disk"),
        report
    );
    let verified = verify_output_file(&output_path).expect("verify output file");
    assert_eq!(verified, serialized);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&output_path)
            .expect("stat probe output")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "probe output must be owner-only");
    }

    write_probe_output(&output_path, &serialized).expect("overwrite probe output");
    assert_eq!(
        verify_output_file(&output_path).expect("verify overwritten file"),
        serialized
    );
}

#[test]
fn full_manifest_round_trip_helpers_are_available() {
    let repo = manifest_repo(true);
    let loaded = load_manifest_file(&manifest_path(repo.path())).expect("load manifest");
    let recorded = record_probed_capability(repo.path(), true).expect("record capability");
    assert_eq!(loaded.manifest, recorded);
    let parsed = OmpManifest::load_from(&manifest_path(repo.path())).expect("parse manifest");
    assert_eq!(parsed, recorded);
}

#[test]
fn opt_in_gate_requires_exact_one() {
    assert!(!opt_in_enabled(None));
    assert!(!opt_in_enabled(Some("")));
    assert!(!opt_in_enabled(Some("0")));
    assert!(!opt_in_enabled(Some("true")));
    assert!(!opt_in_enabled(Some("01")));
    assert!(opt_in_enabled(Some("1")));
}

#[test]
fn omp_probe_library_skips_when_binary_missing_and_errors_without_skip_flag() {
    let repo = manifest_repo(true);
    let root = repo.path();
    let before = fs::read(manifest_path(root)).expect("read manifest before");
    let state = root.join("state");
    let hub_exe = root.join("bin").join("tessik-hub");
    let ambient = BTreeMap::<OsString, OsString>::new();

    let skipped = run_probe(
        ProbeOptions::new(root)
            .with_ambient(Some(&ambient))
            .with_tessik_home(Some(&state))
            .with_hub_exe(Some(&hub_exe))
            .with_skip_when_binary_missing(true),
    )
    .expect("missing binary skips");
    assert_eq!(
        skipped,
        OmpProbeOutcome::Skipped(ContractProbeSkipReason::BinaryMissing)
    );
    assert_eq!(
        fs::read(manifest_path(root)).expect("read manifest after skip"),
        before,
        "skipped probe must not mutate the manifest"
    );

    let error = run_probe(
        ProbeOptions::new(root)
            .with_ambient(Some(&ambient))
            .with_tessik_home(Some(&state))
            .with_hub_exe(Some(&hub_exe)),
    )
    .expect_err("missing binary errors without skip flag");
    assert!(matches!(
        error,
        OmpProbeError::Probe(ContractProbeError::Binary(OmpBinaryError::Missing { .. }))
    ));
    assert_eq!(
        fs::read(manifest_path(root)).expect("read manifest after error"),
        before
    );
}

#[test]
fn omp_probe_library_enforces_manifest_coverage_on_skip_path() {
    let Some(target) = current_target() else {
        return;
    };
    let repo = manifest_repo(true);
    let root = repo.path();
    let before = fs::read(manifest_path(root)).expect("read manifest before");
    let staged_path =
        root.join("resources/omp")
            .join(target)
            .join(if target == "x86_64-pc-windows-msvc" {
                "omp.exe"
            } else {
                "omp"
            });
    fs::create_dir_all(staged_path.parent().expect("staged parent")).expect("create staged dir");
    fs::write(&staged_path, b"tampered staged binary").expect("write staged binary");
    let state = root.join("state");
    let hub_exe = root.join("bin").join("tessik-hub");
    let ambient = BTreeMap::<OsString, OsString>::new();

    for record in [true, false] {
        let error = run_probe(
            ProbeOptions::new(root)
                .with_ambient(Some(&ambient))
                .with_tessik_home(Some(&state))
                .with_hub_exe(Some(&hub_exe))
                .with_skip_when_binary_missing(true)
                .with_record(record),
        )
        .expect_err("tampered staged binary must fail even when probing would skip");
        assert!(matches!(
            error,
            OmpProbeError::Verify(OmpManifestCheckError::ChecksumMismatch { .. })
        ));
    }
    assert_eq!(
        fs::read(manifest_path(root)).expect("manifest unchanged"),
        before
    );
}

#[test]
fn omp_probe_honors_ambient_tessik_omp_bin_once_and_explicit_binary_wins() {
    let repo = manifest_repo(true);
    let root = repo.path();
    let state = root.join("state");
    let hub_exe = root.join("hub-exe");
    let env_missing = root.join("env-missing-omp");
    let explicit_missing = root.join("explicit-missing-omp");
    let mut ambient = BTreeMap::new();
    ambient.insert(
        OsString::from("TESSIK_OMP_BIN"),
        env_missing.clone().into_os_string(),
    );

    let error = run_probe(
        ProbeOptions::new(root)
            .with_ambient(Some(&ambient))
            .with_tessik_home(Some(&state))
            .with_hub_exe(Some(&hub_exe)),
    )
    .expect_err("ambient TESSIK_OMP_BIN path is honored");
    match error {
        OmpProbeError::Probe(ContractProbeError::Binary(OmpBinaryError::Missing { path })) => {
            assert_eq!(path, env_missing)
        }
        other => panic!("expected ambient missing binary error, got {other:?}"),
    }

    let error = run_probe(
        ProbeOptions::new(root)
            .with_binary(Some(&explicit_missing))
            .with_ambient(Some(&ambient))
            .with_tessik_home(Some(&state))
            .with_hub_exe(Some(&hub_exe)),
    )
    .expect_err("explicit binary override wins over ambient env");
    match error {
        OmpProbeError::Probe(ContractProbeError::Binary(OmpBinaryError::Missing { path })) => {
            assert_eq!(path, explicit_missing)
        }
        other => panic!("expected explicit missing binary error, got {other:?}"),
    }

    let skipped = run_probe(
        ProbeOptions::new(root)
            .with_ambient(Some(&ambient))
            .with_tessik_home(Some(&state))
            .with_hub_exe(Some(&hub_exe))
            .with_skip_when_binary_missing(true),
    )
    .expect("missing ambient override skips in skip mode");
    assert_eq!(
        skipped,
        OmpProbeOutcome::Skipped(ContractProbeSkipReason::BinaryMissing)
    );
}

#[cfg(unix)]
mod unix {
    use super::*;

    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    const SCRIPT_VERSION: &str = "18.12.6";

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set mode");
    }

    fn shell_quote(path: &Path) -> String {
        let raw = path.to_string_lossy();
        format!("'{}'", raw.replace('\'', "'\\''"))
    }

    fn manifest_with_hash(hash: &str) -> Value {
        let mut manifest = valid_manifest_value(true);
        for (_, entry) in manifest["targets"].as_object_mut().expect("targets object") {
            entry["sha256"] = json!(hash);
        }
        manifest
    }

    const FOREIGN_OWNED_SCAN_DIRS: &[&str] = &[
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
        "/opt/homebrew/bin",
    ];

    fn find_foreign_owned_executable(euid: u32) -> Option<(PathBuf, String)> {
        for directory in FOREIGN_OWNED_SCAN_DIRS {
            let Ok(entries) = fs::read_dir(directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(metadata) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if !metadata.file_type().is_file()
                    || metadata.uid() == euid
                    || metadata.mode() & 0o022 != 0
                    || metadata.mode() & 0o100 == 0
                {
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                return Some((path, sha256_hex(&bytes)));
            }
        }
        None
    }

    fn write_wrapper(dir: &Path, marker: &Path, version: &str) -> PathBuf {
        let wrapper = dir.join("omp-wrapper");
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then printf 'omp/{version}\\n'; exit 0; fi\n\
             printf 'spawned\\n' > {marker}\n\
             exit 1\n",
            marker = shell_quote(marker),
        );
        fs::write(&wrapper, script.as_bytes()).expect("write wrapper");
        set_mode(&wrapper, 0o700);
        wrapper
    }

    fn library_probe_options<'a>(
        root: &'a Path,
        binary: &'a Path,
        ambient: &'a BTreeMap<OsString, OsString>,
        tessik_home: &'a Path,
        hub_exe: &'a Path,
    ) -> ProbeOptions<'a> {
        ProbeOptions::new(root)
            .with_binary(Some(binary))
            .with_ambient(Some(ambient))
            .with_tessik_home(Some(tessik_home))
            .with_hub_exe(Some(hub_exe))
    }

    #[test]
    fn omp_probe_refuses_checksum_mode_executable_and_version_bad_overrides() {
        let ambient = BTreeMap::<OsString, OsString>::new();
        let mismatch_hash = "b".repeat(64);
        let cases: [(&str, &str); 4] = [
            ("checksum mismatch", mismatch_hash.as_str()),
            ("writable by others", mismatch_hash.as_str()),
            ("not executable", mismatch_hash.as_str()),
            ("version mismatch", ""),
        ];

        for (name, expected_hash) in cases {
            let repo = tempfile::tempdir().expect("tempdir");
            let root = repo.path();
            let marker = root.join("spawn-marker");
            let wrapper = write_wrapper(
                root,
                &marker,
                if name == "version mismatch" {
                    "18.12.999"
                } else {
                    SCRIPT_VERSION
                },
            );
            let manifest_hash = if expected_hash.is_empty() {
                sha256_hex(&fs::read(&wrapper).expect("read wrapper"))
            } else {
                expected_hash.to_string()
            };
            write_manifest(root, &manifest_with_hash(&manifest_hash));
            let mode = match name {
                "writable by others" => 0o720,
                "not executable" => 0o600,
                _ => 0o700,
            };
            set_mode(&wrapper, mode);

            let state = root.join("state");
            let hub_exe = root.join("hub-exe");
            let error = run_probe(library_probe_options(
                root, &wrapper, &ambient, &state, &hub_exe,
            ))
            .expect_err("bad override must refuse");
            let typed_matches = match name {
                "checksum mismatch" => matches!(
                    error,
                    OmpProbeError::Probe(ContractProbeError::Binary(
                        OmpBinaryError::ChecksumMismatch { .. }
                    ))
                ),
                "writable by others" => matches!(
                    error,
                    OmpProbeError::Probe(ContractProbeError::Binary(
                        OmpBinaryError::WritableByOthers { .. }
                    ))
                ),
                "not executable" => matches!(
                    error,
                    OmpProbeError::Probe(ContractProbeError::Binary(
                        OmpBinaryError::NotExecutable { .. }
                    ))
                ),
                "version mismatch" => matches!(
                    error,
                    OmpProbeError::Probe(ContractProbeError::Binary(
                        OmpBinaryError::VersionMismatch { .. }
                    ))
                ),
                _ => false,
            };
            assert!(typed_matches, "{name}: unexpected typed error: {error:?}");
            assert!(
                !error
                    .to_string()
                    .contains(wrapper.to_string_lossy().as_ref()),
                "{name}: sanitized error leaked wrapper path: {error}"
            );
            assert!(
                !error.to_string().contains("synthetic-sentinel"),
                "{name}: error leaked prompt or sentinel text: {error}"
            );
            assert!(
                !marker.exists(),
                "{name}: bad override must not spawn the wrapper"
            );
        }
    }

    #[test]
    fn omp_probe_uses_staged_host_target_binary_when_no_explicit_override() {
        let Some(target) = current_target() else {
            return;
        };
        let repo = tempfile::tempdir().expect("tempdir");
        let root = repo.path();
        let staged =
            root.join("resources/omp")
                .join(target)
                .join(if target == "x86_64-pc-windows-msvc" {
                    "omp.exe"
                } else {
                    "omp"
                });
        fs::create_dir_all(staged.parent().expect("staged parent")).expect("create staged dir");
        write_manifest(root, &manifest_with_hash(&"b".repeat(64)));
        fs::write(&staged, b"#!/bin/sh\nexit 1\n").expect("write staged binary");
        set_mode(&staged, 0o700);
        let ambient = BTreeMap::<OsString, OsString>::new();
        let state = root.join("state");
        let hub_exe = root.join("hub-exe");
        let error = run_probe(
            ProbeOptions::new(root)
                .with_ambient(Some(&ambient))
                .with_tessik_home(Some(&state))
                .with_hub_exe(Some(&hub_exe))
                .with_skip_when_binary_missing(true),
        )
        .expect_err("staged binary hash coverage is enforced before resolution");
        assert!(
            matches!(
                error,
                OmpProbeError::Verify(OmpManifestCheckError::ChecksumMismatch { .. })
            ),
            "unexpected typed error: {error:?}"
        );
    }

    #[test]
    fn omp_probe_refuses_wrong_owner_override() {
        let euid = nix::unistd::geteuid().as_raw();
        let repo = tempfile::tempdir().expect("tempdir");
        let root = repo.path();
        let marker = root.join("spawn-marker");
        let fixture = if euid == 0 {
            let wrapper = write_wrapper(root, &marker, SCRIPT_VERSION);
            let foreign_uid = if euid == 65534 { 65533 } else { 65534 };
            if std::os::unix::fs::chown(&wrapper, Some(foreign_uid), None).is_ok() {
                let hash = sha256_hex(&fs::read(&wrapper).expect("read foreign-owned fixture"));
                Some((wrapper, Some(marker), hash))
            } else {
                let _ = fs::remove_file(&wrapper);
                find_foreign_owned_executable(euid).map(|(binary, hash)| (binary, None, hash))
            }
        } else {
            find_foreign_owned_executable(euid).map(|(binary, hash)| (binary, None, hash))
        };
        let Some((binary, wrapper_marker, binary_hash)) = fixture else {
            eprintln!(
                "skipping omp_probe_refuses_wrong_owner_override: environment exposes no \
                 foreign-owned regular executable with safe mode; deterministic WrongOwner \
                 coverage lives in tessik-agent unit test \
                 omp::binary::tests::unix_permission_checks_match_contract"
            );
            return;
        };
        write_manifest(root, &manifest_with_hash(&binary_hash));

        let state = root.join("state");
        let hub_exe = root.join("hub-exe");
        let ambient = BTreeMap::<OsString, OsString>::new();
        let error = run_probe(library_probe_options(
            root, &binary, &ambient, &state, &hub_exe,
        ))
        .expect_err("wrong owner must refuse");
        assert!(
            matches!(
                error,
                OmpProbeError::Probe(ContractProbeError::Binary(
                    OmpBinaryError::WrongOwner { .. }
                ))
            ),
            "unexpected typed error: {error:?}"
        );
        assert!(
            !error
                .to_string()
                .contains(binary.to_string_lossy().as_ref()),
            "sanitized error leaked binary path: {error}"
        );
        if let Some(marker) = wrapper_marker {
            assert!(!marker.exists(), "wrong-owner wrapper must not be spawned");
        }
    }
}
