//! CLI argument-validation integration tests for `cargo xtask card-harness`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask crate lives under the repository root")
        .to_path_buf()
}

fn run_xtask(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(args)
        .env_remove("TESSIK_LOOPBACK_LOGGING_PROBE")
        .current_dir(repo_root())
        .output()
        .expect("spawn xtask binary")
}

#[test]
fn card_harness_rejects_missing_unknown_and_extra_arguments_with_usage_exit_2() {
    let cases: &[&[&str]] = &[
        &["card-harness"],
        &["card-harness", "--bogus"],
        &["card-harness", "--check", "extra"],
        &["gen", "extra"],
        &["unknown-command"],
    ];
    for args in cases {
        let output = run_xtask(args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "args {args:?} must exit 2, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("usage: xtask"),
            "args {args:?} must print usage to stderr, got {stderr:?}"
        );
        assert!(
            output.stdout.is_empty(),
            "usage errors must not write stdout: {:?}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

const LOGGING_PROBE_ENV: &str = "TESSIK_LOOPBACK_LOGGING_PROBE";
const LOGGING_PROBE_TOKEN_PREFIX: &str = "tessik-loopback-probe-token=";
const LOGGING_PROBE_URL_PREFIX: &str = "tessik-loopback-probe-url=";

fn decode_probe_bytes(encoded: &str) -> Vec<u8> {
    if encoded.is_empty() {
        return Vec::new();
    }
    encoded
        .split(',')
        .map(|part| {
            part.parse::<u8>()
                .unwrap_or_else(|error| panic!("invalid probe byte {part:?}: {error}"))
        })
        .collect()
}

fn probe_report_value<'a>(stdout: &'a str, prefix: &str) -> &'a str {
    stdout
        .lines()
        .find_map(|line| line.strip_prefix(prefix))
        .unwrap_or_else(|| panic!("probe stdout missing {prefix}: {stdout:?}"))
}

#[test]
fn logging_probe_env_mode_reports_encoded_token_and_url_without_leaks() {
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .env(LOGGING_PROBE_ENV, "1")
        .current_dir(repo_root())
        .output()
        .expect("spawn xtask binary in logging probe mode");
    let stdout = String::from_utf8(output.stdout).expect("probe stdout is UTF-8");
    let stderr = String::from_utf8(output.stderr).expect("probe stderr is UTF-8");
    assert_eq!(
        output.status.code(),
        Some(0),
        "probe mode must exit 0, stdout: {stdout:?}, stderr: {stderr:?}"
    );
    assert!(stderr.is_empty(), "probe mode wrote stderr: {stderr:?}");
    let token = String::from_utf8(decode_probe_bytes(probe_report_value(
        &stdout,
        LOGGING_PROBE_TOKEN_PREFIX,
    )))
    .expect("probe token is UTF-8");
    let url = String::from_utf8(decode_probe_bytes(probe_report_value(
        &stdout,
        LOGGING_PROBE_URL_PREFIX,
    )))
    .expect("probe URL is UTF-8");
    assert!(!token.is_empty(), "probe token must not be empty");
    assert!(
        url.starts_with("http://127.0.0.1:") && url.ends_with(&format!("/{token}")),
        "unexpected probe URL {url:?}"
    );
    assert!(
        !stdout.contains(&url) && !stdout.contains(&token),
        "probe stdout leaked the raw URL or token: {stdout:?}"
    );
    assert!(
        !stderr.contains(&url) && !stderr.contains(&token),
        "probe stderr leaked the raw URL or token: {stderr:?}"
    );
}
