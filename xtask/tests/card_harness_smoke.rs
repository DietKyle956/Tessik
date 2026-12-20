//! Smoke tests for `cargo xtask card-harness --check` that boot a real Hub.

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
        .current_dir(repo_root())
        .output()
        .expect("spawn xtask binary")
}

#[test]
fn card_harness_check_exits_zero_with_structured_pass_lines() {
    let output = run_xtask(&["card-harness", "--check"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "card-harness --check failed with {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status.code()
    );

    let lines: Vec<&str> = stdout.lines().filter(|line| !line.is_empty()).collect();
    assert!(
        !lines.is_empty(),
        "harness must print structured check lines"
    );
    for line in &lines {
        assert!(
            line.starts_with("PASS ") || line.starts_with("FAIL "),
            "unstructured harness output line: {line:?}"
        );
        assert!(
            !line.starts_with("FAIL "),
            "successful harness run must not contain FAIL lines: {line:?}"
        );
    }
    for expected in [
        "PASS setup.fixtures",
        "PASS http.meta-auth",
        "PASS http.card-detail-revisions",
        "PASS http.commands-answer",
        "PASS http.commands-thread-read",
        "PASS http.commands-withdraw",
        "PASS http.commands-effect-gating",
        "PASS http.artifact-delivery",
        "PASS events.compact-and-filters",
        "PASS activity.visibility",
        "PASS reference-host.page",
        "PASS containment.mount-rejections",
        "PASS containment.data-only-csp",
        "PASS containment.reference-host-static",
        "PASS containment.canary-zero-requests",
        "PASS containment.browser-corpus",
        "PASS containment.loopback.exact-get",
        "PASS containment.loopback.get-only",
        "PASS containment.loopback.uniform-404",
        "PASS containment.loopback.token-shape-redaction",
        "PASS containment.loopback.no-token-logging",
        "PASS containment.loopback.teardown",
        "PASS containment.loopback.frame-cap",
        "PASS containment.loopback.isolation",
        "PASS containment.loopback.raster-policy",
        "PASS containment.loopback.bridge-hash-crlf",
        "PASS teardown.hub",
        "PASS post-shutdown.effect-resolution",
        "PASS teardown.home-removed",
    ] {
        assert!(
            lines.contains(&expected),
            "missing expected harness line {expected:?}\nstdout:\n{stdout}"
        );
    }
    assert!(
        stderr.trim().is_empty(),
        "successful harness run should not write stderr: {stderr}"
    );
}
