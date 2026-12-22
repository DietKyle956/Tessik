//! Smoke tests for `cargo xtask omp-probe`: CLI usage, strict
//! `--verify-output`, clean skip behavior, typed bad-override refusal without
//! spawning, and the ignored opt-in pinned-binary end-to-end probe.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
#[cfg(unix)]
use sha2::{Digest, Sha256};
use tessik_agent::omp::{
    CONTRACT_PROBE_DEFAULT_MODEL_IDS, CONTRACT_PROBE_PROMPT, CONTRACT_PROBE_STEER_MESSAGE,
    ContractProbeSkipReason, current_target, load_manifest_file, serialize_contract_probe_report,
    verify_contract_probe_output,
};
use tessik_contract::SessionEvent;
use xtask::omp_manifest::verify_manifest;
use xtask::omp_probe::{OmpProbeOutcome, ProbeOptions, opt_in_enabled, run_probe};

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
    let cases: [&[&str]; 16] = [
        &["omp-probe", "extra"],
        &["omp-probe", "--unknown"],
        &["omp-probe", "--binary"],
        &["omp-probe", "--output"],
        &["omp-probe", "--verify-output"],
        &["omp-probe", "--verify-output", "one", "extra"],
        &["omp-probe", "--verify-output", "one", "--record"],
        &["omp-probe", "--verify-output", "one", "--no-record"],
        &["omp-probe", "--binary", "one", "--binary", "two"],
        &["omp-probe", "--record", "--record"],
        &["omp-probe", "--record", "--no-record"],
        &["omp-probe", "--no-record", "--record"],
        &["omp-probe", "--no-record", "--no-record"],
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
        assert!(
            stderr_text.contains("--no-record"),
            "args {args:?} usage missing --no-record:\n{stderr_text}"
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
    assert!(
        !manifest_path(root).exists(),
        "--verify-output must neither require nor write the manifest"
    );
}

#[test]
fn omp_probe_cli_skips_cleanly_without_binary_and_maps_skip_reason() {
    let repo = manifest_repo(true);
    let root = repo.path();
    let before = fs::read(manifest_path(root)).expect("read manifest before");
    let output_path = root.join("probe-output.json");

    let flag_sets: [&[&str]; 3] = [
        &["omp-probe", "--skip-if-unconfigured"],
        &["omp-probe", "--skip-if-unconfigured", "--record"],
        &["omp-probe", "--skip-if-unconfigured", "--no-record"],
    ];
    for flags in flag_sets {
        let mut args = flags.to_vec();
        args.push("--output");
        args.push(output_path.to_str().expect("output path"));
        let output = run_xtask(root, &args);
        assert!(
            output.status.success(),
            "skip probe must exit zero for {args:?}: {}",
            stderr(&output)
        );
        let stdout = stdout(&output);
        assert!(
            stdout.contains("omp-probe: skipped (binary_missing)"),
            "missing skip line for {args:?}: {stdout}"
        );
        assert!(
            stdout.contains(ContractProbeSkipReason::BinaryMissing.as_str()),
            "skip reason mapping missing for {args:?}: {stdout}"
        );
        assert_eq!(
            fs::read(manifest_path(root)).expect("read manifest after"),
            before,
            "skipped probe must not mutate the manifest for {args:?}"
        );
        assert!(
            !output_path.exists(),
            "skipped probe must not write output for {args:?}"
        );
    }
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
        .with_skip_when_binary_missing(true);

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

            assert!(
                completed.manifest.is_some(),
                "default probe run must record the measured capability"
            );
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

    #[test]
    fn omp_probe_cli_refuses_bad_overrides_without_spawning() {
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
            let before = fs::read(manifest_path(root)).expect("read manifest before");
            let mode = match name {
                "writable by others" => 0o720,
                "not executable" => 0o600,
                _ => 0o700,
            };
            set_mode(&wrapper, mode);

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
            assert_eq!(
                fs::read(manifest_path(root)).expect("read manifest after"),
                before,
                "{name}: failed probe must leave manifest byte-for-byte unchanged"
            );
        }
    }

    #[test]
    fn omp_probe_cli_refuses_wrong_owner_override() {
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
                "skipping omp_probe_cli_refuses_wrong_owner_override: environment exposes no \
                 foreign-owned regular executable with safe mode; deterministic WrongOwner \
                 coverage lives in tessik-agent unit test \
                 omp::binary::tests::unix_permission_checks_match_contract"
            );
            return;
        };
        write_manifest(root, &manifest_with_hash(&binary_hash));
        let before = fs::read(manifest_path(root)).expect("read manifest before");

        let cli = run_xtask(
            root,
            &[
                "omp-probe",
                "--binary",
                binary.to_str().expect("candidate path"),
            ],
        );
        assert!(!cli.status.success());
        let cli_stderr = stderr(&cli);
        assert!(
            cli_stderr.contains("wrong owner"),
            "CLI stderr missing wrong owner: {cli_stderr}"
        );
        assert!(
            !cli_stderr.contains(binary.to_string_lossy().as_ref()),
            "CLI stderr leaked binary path: {cli_stderr}"
        );
        if let Some(marker) = wrapper_marker {
            assert!(!marker.exists(), "wrong-owner wrapper must not be spawned");
        }
        assert_eq!(
            fs::read(manifest_path(root)).expect("read manifest after"),
            before,
            "wrong-owner refusal must leave the manifest byte-for-byte unchanged"
        );
    }
}
