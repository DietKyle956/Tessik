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
