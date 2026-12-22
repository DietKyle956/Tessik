//! Acceptance tests for `cargo xtask omp-probe`: CLI usage, strict probe
//! output verification, manifest capability recording, typed bad-override
//! refusal, clean skip behavior, and the opt-in pinned-binary smoke test.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tessik_agent::omp::{
    CONTRACT_PROBE_DEFAULT_MODEL_IDS, CONTRACT_PROBE_PROMPT, CONTRACT_PROBE_STEER_MESSAGE,
    ContractProbeError, ContractProbeOutputError, ContractProbeReport, ContractProbeSkipReason,
    OmpBinaryError, OmpManifest, OmpManifestError, current_target, load_manifest_file,
    serialize_contract_probe_report, verify_contract_probe_output,
};
use tessik_contract::SessionEvent;
use xtask::omp_manifest::{
    BinaryStatus, OmpManifestCheckError, record_probed_capability, verify_manifest,
};
use xtask::omp_probe::{
    OmpProbeError, OmpProbeOutcome, ProbeOptions, complete_probe, opt_in_enabled, run_probe,
    verify_output_file, write_probe_output,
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

fn private_tempdir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("create private tempdir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))
            .expect("set private tempdir mode");
    }
    dir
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

fn canonical_report_json() -> String {
    let report = verify_contract_probe_output(&valid_report_json().to_string())
        .expect("valid report fixture");
    serialize_contract_probe_report(&report).expect("serialize report fixture")
}

fn run_xtask(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(args)
        .current_dir(root)
        .env_remove("TESSIK_OMP_BIN")
        .env_remove("TESSIK_HOME")
        .output()
        .expect("spawn xtask binary")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn omp_probe_usage_errors_exit_two_with_updated_usage() {
    let repo = tempfile::tempdir().expect("tempdir");
    let root = repo.path();
    let cases: [&[&str]; 12] = [
        &["omp-probe", "extra"],
        &["omp-probe", "--unknown"],
        &["omp-probe", "--binary"],
        &["omp-probe", "--output"],
        &["omp-probe", "--verify-output"],
        &["omp-probe", "--verify-output", "one", "extra"],
        &["omp-probe", "--verify-output", "one", "--record"],
        &["omp-probe", "--binary", "one", "--binary", "two"],
        &["omp-probe", "--record", "--record"],
        &[
            "omp-probe",
            "--skip-if-unconfigured",
            "--skip-if-unconfigured",
        ],
        &["omp-probe", "--output", "one", "--output", "two"],
        &["omp-probe", "--binary"],
    ];

    for args in cases {
        let output = run_xtask(root, args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "args {args:?} did not exit 2: stderr={}",
            stderr(&output)
        );
        let stderr_text = stderr(&output);
        assert!(
            stderr_text.contains("usage: xtask") && stderr_text.contains("omp-probe"),
            "args {args:?} missing updated usage:\n{stderr_text}"
        );
    }
}

#[test]
fn verify_output_accepts_valid_report_and_rejects_malformed_tampered_and_inconsistent() {
    let repo = tempfile::tempdir().expect("tempdir");
    let root = repo.path();
    let valid_path = root.join("valid-report.json");
    fs::write(&valid_path, valid_report_json().to_string()).expect("write valid report");

    let output = run_xtask(
        root,
        &[
            "omp-probe",
            "--verify-output",
            valid_path.to_str().expect("path"),
        ],
    );
    assert!(
        output.status.success(),
        "valid probe output rejected: {}",
        stderr(&output)
    );
    let expected = canonical_report_json();
    assert_eq!(stdout(&output).trim(), expected);
    assert_eq!(
        verify_contract_probe_output(&stdout(&output)).expect("stdout verifies"),
        verify_contract_probe_output(&expected).expect("expected verifies")
    );

    let malformed_path = root.join("malformed.json");
    fs::write(&malformed_path, "{").expect("write malformed report");
    let output = run_xtask(
        root,
        &[
            "omp-probe",
            "--verify-output",
            malformed_path.to_str().expect("path"),
        ],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("malformed contract probe JSON"),
        "{}",
        stderr(&output)
    );

    let mut tampered = valid_report_json();
    tampered["protocol"] = json!(1);
    let tampered_path = root.join("tampered.json");
    fs::write(&tampered_path, tampered.to_string()).expect("write tampered report");
    let output = run_xtask(
        root,
        &[
            "omp-probe",
            "--verify-output",
            tampered_path.to_str().expect("path"),
        ],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("required protocol 2"),
        "{}",
        stderr(&output)
    );

    let mut inconsistent = valid_report_json();
    inconsistent["capabilities"]["nativeMidTurnSteering"] = json!(false);
    let inconsistent_path = root.join("inconsistent.json");
    fs::write(&inconsistent_path, inconsistent.to_string()).expect("write inconsistent report");
    let output = run_xtask(
        root,
        &[
            "omp-probe",
            "--verify-output",
            inconsistent_path.to_str().expect("path"),
        ],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("steering evidence contradicts"),
        "{}",
        stderr(&output)
    );

    let missing_path = root.join("missing-report.json");
    let output = run_xtask(
        root,
        &[
            "omp-probe",
            "--verify-output",
            missing_path.to_str().expect("path"),
        ],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("failed to read probe output"),
        "{}",
        stderr(&output)
    );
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
        OmpProbeError::Record(OmpManifestCheckError::Manifest(OmpManifestError::InvalidJson(
            _,
        ))) => {}
        other => panic!("expected Record(Manifest(InvalidJson)), got {other:?}"),
    }
    assert_eq!(
        fs::read(manifest_path(malformed_root)).expect("malformed unchanged"),
        malformed_before
    );

    let missing = tempfile::tempdir().expect("tempdir");
    let error = complete_probe(missing.path(), &report, true).expect_err("missing manifest");
    match error {
        OmpProbeError::Record(OmpManifestCheckError::Manifest(OmpManifestError::Read {
            path,
            ..
        })) => assert_eq!(path, manifest_path(missing.path())),
        other => panic!("expected Record(Manifest(Read)), got {other:?}"),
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
    let loaded = load_manifest_file(&manifest_path(root)).expect("recorded manifest valid");
    assert!(loaded.manifest.capabilities.native_mid_turn_steering);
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
#[ignore = "requires verified pinned OMP binary; run with -P omp-contract --run-ignored only and TESSIK_OMP_CONTRACT=1"]
fn omp_contract_probe_end_to_end_against_verified_pinned_binary() {
    if !opt_in_enabled(std::env::var("TESSIK_OMP_CONTRACT").ok().as_deref()) {
        println!("omp-probe: skipped (TESSIK_OMP_CONTRACT is not 1)");
        return;
    }

    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repository root");
    let source_manifest = repo_root.join(MANIFEST_RELATIVE_PATH);
    let source_bytes = fs::read(&source_manifest).expect("read pinned manifest");

    let temp_repo = tempfile::tempdir().expect("temp repo");
    let temp_root = temp_repo.path();
    let target_manifest = manifest_path(temp_root);
    fs::create_dir_all(target_manifest.parent().expect("manifest parent"))
        .expect("create manifest dir");
    fs::write(&target_manifest, &source_bytes).expect("copy manifest");
    let loaded = load_manifest_file(&target_manifest).expect("load copied manifest");

    let target = current_target().expect("supported host target");
    let staged_name = if target == "x86_64-pc-windows-msvc" {
        "omp.exe"
    } else {
        "omp"
    };
    let env_binary = std::env::var_os("TESSIK_OMP_BIN")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let staged = repo_root
        .join("resources/omp")
        .join(target)
        .join(staged_name);
    let cached = std::env::var_os("TESSIK_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|home| {
            home.join("omp")
                .join(&loaded.manifest.version)
                .join(staged_name)
        })
        .filter(|path| path.is_file());
    let resolved_binary = env_binary
        .or_else(|| staged.is_file().then_some(staged))
        .or(cached);

    let state = private_tempdir();
    let hub_exe = std::env::current_exe().expect("current executable");
    let options = ProbeOptions::new(temp_root)
        .with_binary(resolved_binary.as_deref())
        .with_tessik_home(Some(state.path()))
        .with_hub_exe(Some(&hub_exe))
        .with_skip_when_binary_missing(true)
        .with_record(true);

    match run_probe(options).expect("contract probe end-to-end") {
        OmpProbeOutcome::Skipped(reason) => {
            println!("omp-probe: skipped ({})", reason.as_str());
        }
        OmpProbeOutcome::Completed(completed) => {
            let report = &completed.report;
            assert_eq!(report.protocol, 2);
            assert_eq!(
                report.verified_default_models,
                CONTRACT_PROBE_DEFAULT_MODEL_IDS
                    .iter()
                    .map(|model| (*model).to_string())
                    .collect::<Vec<_>>()
            );
            assert!(
                !report.events.is_empty(),
                "probe must emit normalized session events"
            );
            assert!(report.events.iter().any(|event| matches!(
                event,
                SessionEvent::UserMessage(message)
                    if !message.steering && message.text == CONTRACT_PROBE_PROMPT
            )));
            assert!(
                report
                    .events
                    .iter()
                    .any(|event| matches!(event, SessionEvent::AssistantMessage(_)))
            );
            assert!(report.events.iter().any(|event| matches!(
                event,
                SessionEvent::SteeringUpdated(update)
                    if update.queued_steering > 0 || update.live_steered > 0
            )));
            assert!(report.events.iter().any(|event| matches!(
                event,
                SessionEvent::UserMessage(message)
                    if message.steering && message.text == CONTRACT_PROBE_STEER_MESSAGE
            )));

            assert!(completed.manifest.is_some());
            let recorded = load_manifest_file(&target_manifest).expect("load recorded manifest");
            assert_eq!(
                recorded.manifest.capabilities.native_mid_turn_steering,
                report.capabilities.native_mid_turn_steering
            );
            let verified = verify_manifest(temp_root).expect("verify recorded manifest");
            assert_eq!(
                verified.native_mid_turn_steering,
                report.capabilities.native_mid_turn_steering
            );

            assert_eq!(
                fs::read(&source_manifest).expect("re-read source manifest"),
                source_bytes,
                "opt-in probe must never mutate the repository manifest"
            );
        }
    }
}

#[test]
fn omp_probe_cli_skips_cleanly_without_binary_and_maps_skip_reason() {
    let repo = manifest_repo(true);
    let root = repo.path();
    let before = fs::read(manifest_path(root)).expect("read manifest before");
    let output_path = root.join("probe-output.json");

    let output = run_xtask(
        root,
        &[
            "omp-probe",
            "--skip-if-unconfigured",
            "--record",
            "--output",
            output_path.to_str().expect("output path"),
        ],
    );
    assert!(
        output.status.success(),
        "skip probe must exit zero: {}",
        stderr(&output)
    );
    let stdout = stdout(&output);
    assert!(
        stdout.contains("omp-probe: skipped (binary_missing)"),
        "missing skip line: {stdout}"
    );
    assert!(
        stdout.contains(ContractProbeSkipReason::BinaryMissing.as_str()),
        "skip reason mapping missing: {stdout}"
    );
    assert_eq!(
        fs::read(manifest_path(root)).expect("read manifest after"),
        before,
        "skipped probe must not mutate the manifest"
    );
    assert!(!output_path.exists(), "skipped probe must not write output");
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

#[test]
fn omp_probe_library_skips_when_binary_missing_and_errors_without_skip_flag() {
    let repo = manifest_repo(true);
    let root = repo.path();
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
}

#[cfg(unix)]
mod unix {
    use super::*;

    use std::os::unix::fs::PermissionsExt;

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

            let cli = run_xtask(
                root,
                &[
                    "omp-probe",
                    "--binary",
                    wrapper.to_str().expect("wrapper path"),
                ],
            );
            assert!(!cli.status.success(), "{name}: CLI must fail");
            let cli_stderr = stderr(&cli);
            assert!(
                cli_stderr.contains(name),
                "{name}: CLI stderr missing error summary: {cli_stderr}"
            );
            assert!(
                !cli_stderr.contains(wrapper.to_string_lossy().as_ref()),
                "{name}: CLI stderr leaked wrapper path: {cli_stderr}"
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
        .expect_err("staged binary is selected and checksum-checked");
        assert!(
            matches!(
                error,
                OmpProbeError::Probe(ContractProbeError::Binary(
                    OmpBinaryError::ChecksumMismatch { .. }
                ))
            ),
            "unexpected typed error: {error:?}"
        );
    }

    #[test]
    fn omp_probe_refuses_wrong_owner_override_when_available() {
        use std::os::unix::fs::MetadataExt;

        let candidate = Path::new("/usr/bin/env");
        let Ok(meta) = fs::symlink_metadata(candidate) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return;
        }
        if meta.uid() == nix::unistd::geteuid().as_raw() {
            return;
        }
        let repo = manifest_repo(true);
        let root = repo.path();
        let state = root.join("state");
        let hub_exe = root.join("hub-exe");
        let ambient = BTreeMap::<OsString, OsString>::new();
        let error = run_probe(library_probe_options(
            root, candidate, &ambient, &state, &hub_exe,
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

        let cli = run_xtask(
            root,
            &[
                "omp-probe",
                "--binary",
                candidate.to_str().expect("candidate path"),
            ],
        );
        assert!(!cli.status.success());
        assert!(
            stderr(&cli).contains("wrong owner"),
            "CLI stderr missing wrong owner: {}",
            stderr(&cli)
        );
        assert!(
            !stderr(&cli).contains(candidate.to_string_lossy().as_ref()),
            "CLI stderr leaked binary path: {}",
            stderr(&cli)
        );
    }
}
