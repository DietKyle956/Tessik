use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run_xtask(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(args)
        .current_dir(root)
        .output()
        .expect("spawn xtask binary")
}

fn write_file(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(path, contents).expect("write fixture file");
}

fn clean_fixture() -> tempfile::TempDir {
    let repo = tempfile::tempdir().expect("create tempdir");
    let root = repo.path();
    write_file(
        root,
        "docs/README.md",
        "# Docs\n\n- [agents/domain.md](agents/domain.md)\n",
    );
    write_file(root, "docs/agents/domain.md", "# Domain\n");
    repo
}

fn assert_failure(output: &Output, expected: &str) -> String {
    assert!(
        !output.status.success(),
        "check-docs unexpectedly succeeded\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains(expected),
        "stderr missing {expected:?}:\n{stderr}"
    );
    stderr
}

#[test]
fn clean_tree_passes() {
    let repo = clean_fixture();
    let root = repo.path();

    let output = run_xtask(root, &["check-docs"]);
    assert!(
        output.status.success(),
        "check-docs failed on a clean tree: {}\ns stdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn unlisted_living_page_fails() {
    let repo = clean_fixture();
    let root = repo.path();
    write_file(root, "docs/agents/extra.md", "# Extra\n");

    let output = run_xtask(root, &["check-docs"]);
    assert_failure(&output, "unlisted living doc: docs/agents/extra.md");
}

#[test]
fn listed_missing_page_fails() {
    let repo = clean_fixture();
    let root = repo.path();
    write_file(
        root,
        "docs/README.md",
        "# Docs\n\n- [agents/domain.md](agents/domain.md)\n- [missing](guides/missing.md)\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert_failure(&output, "listed doc missing: docs/guides/missing.md");
}

#[test]
fn broken_relative_link_under_docs_fails() {
    let repo = clean_fixture();
    let root = repo.path();
    write_file(
        root,
        "docs/agents/domain.md",
        "# Domain\n\nSee [missing](../guides/missing.md#part).\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert_failure(
        &output,
        "broken relative link: docs/agents/domain.md -> ../guides/missing.md#part",
    );
}

#[test]
fn broken_relative_link_in_adr_fails() {
    let repo = clean_fixture();
    let root = repo.path();
    write_file(
        root,
        "docs/adr/0001-test.md",
        "# ADR\n\nSee [missing](../guides/missing.md).\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert_failure(
        &output,
        "broken relative link: docs/adr/0001-test.md -> ../guides/missing.md",
    );
}

#[test]
fn directory_targets_and_ignored_relative_links_pass() {
    let repo = clean_fixture();
    let root = repo.path();
    fs::create_dir_all(root.join("docs/adr")).expect("create adr dir");
    write_file(
        root,
        "docs/README.md",
        "# Docs\n\n- [agents/domain.md](agents/domain.md)\n- [agents/runbook.md](agents/runbook.md)\n- [adr](adr/)\n\n\
         [site](https://example.com/missing) [anchor](#part) [mail](mailto:x@y) [root](/missing)\n",
    );
    write_file(
        root,
        "docs/agents/domain.md",
        "# Domain\n\n[run guide](runbook.md \"Run guide\")\n",
    );
    write_file(root, "docs/agents/runbook.md", "# Run\n");

    let output = run_xtask(root, &["check-docs"]);
    assert!(
        output.status.success(),
        "check-docs failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn adr_and_research_pages_need_no_index_entry() {
    let repo = clean_fixture();
    let root = repo.path();
    write_file(root, "docs/adr/0001-test.md", "# ADR\n");
    write_file(root, "docs/research/note.md", "# Note\n");

    let output = run_xtask(root, &["check-docs"]);
    assert!(
        output.status.success(),
        "check-docs failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn extra_arguments_exit_with_usage() {
    let repo = clean_fixture();
    let root = repo.path();

    let output = run_xtask(root, &["check-docs", "unexpected"]);
    assert_eq!(output.status.code(), Some(2), "extra args must exit 2");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("usage: xtask") && stderr.contains("check-docs"),
        "usage text missing:\n{stderr}"
    );
}

#[test]
fn missing_repo_rooted_backticked_path_in_living_page_fails() {
    let repo = clean_fixture();
    let root = repo.path();
    fs::create_dir_all(root.join("crates")).expect("create crates dir");
    write_file(
        root,
        "docs/agents/domain.md",
        "# Domain\n\nCrates live under `crates/missing/src`.\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert_failure(
        &output,
        "missing repo-rooted path: docs/agents/domain.md -> crates/missing/src",
    );
}

#[test]
fn missing_repo_rooted_backticked_path_in_agents_md_fails() {
    let repo = clean_fixture();
    let root = repo.path();
    fs::create_dir_all(root.join("crates")).expect("create crates dir");
    write_file(
        root,
        "AGENTS.md",
        "# Agents\n\nRead `crates/missing/lib.rs`.\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert_failure(
        &output,
        "missing repo-rooted path: AGENTS.md -> crates/missing/lib.rs",
    );
}

#[test]
fn missing_repo_rooted_backticked_path_in_root_readme_fails() {
    let repo = clean_fixture();
    let root = repo.path();
    fs::create_dir_all(root.join("crates")).expect("create crates dir");
    write_file(
        root,
        "README.md",
        "# Readme\n\nSee `crates/missing/README.md`.\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert_failure(
        &output,
        "missing repo-rooted path: README.md -> crates/missing/README.md",
    );
}

#[test]
fn coding_standards_is_excluded_from_repo_rooted_path_check() {
    let repo = clean_fixture();
    let root = repo.path();
    fs::create_dir_all(root.join("crates")).expect("create crates dir");
    write_file(
        root,
        "CODING_STANDARDS.md",
        "# Standards\n\nSee `crates/missing/src/lib.rs`.\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert!(
        output.status.success(),
        "CODING_STANDARDS.md must be excluded: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn ignored_backticked_token_classes_pass() {
    let repo = clean_fixture();
    let root = repo.path();
    fs::create_dir_all(root.join("crates/existing")).expect("create crates dir");
    write_file(root, "crates/existing/lib.rs", "");
    write_file(
        root,
        "docs/agents/domain.md",
        "# Domain\n\n\
         - wildcards: `crates/*/src`, `crates/?/src`, `crates/<name>/src`, `docs/{a,b}/x`, `crates/a.../b`\n\
         - env: `~/crates/missing`, `$HOME/crates/missing`, `${HOME}/crates/missing`, `%USERPROFILE%/crates/missing`\n\
         - urls: `https://example.com/crates/missing`, `mailto:team/crates@example.com`\n\
         - absolute and routes: `/crates/missing`, `/api/crates/missing`\n\
         - runtime filenames: `missing.md`, `crates`\n\
         - build output: `web/dist`\n\
         - runtime data layout: `sessions/`, `omp/sessions/`, `logs/hub.log`\n\
         - git refs: `origin/main`\n\
         - media types: `application/json`\n\
         - existing path: `crates/existing/lib.rs`\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert!(
        output.status.success(),
        "ignored token classes must not fail: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn missing_repo_rooted_path_with_unknown_top_level_segment_fails() {
    let repo = clean_fixture();
    let root = repo.path();
    write_file(
        root,
        "docs/agents/domain.md",
        "# Domain\n\nLegacy tools live in `nonexistent-root/crates/missing`.\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert_failure(
        &output,
        "missing repo-rooted path: docs/agents/domain.md -> nonexistent-root/crates/missing",
    );
}

#[test]
fn runtime_and_build_directories_are_ignored() {
    let repo = clean_fixture();
    let root = repo.path();
    fs::create_dir_all(root.join("desktop/ui")).expect("create desktop/ui dir");
    fs::create_dir_all(root.join("ios")).expect("create ios dir");
    write_file(
        root,
        "docs/agents/domain.md",
        "# Domain\n\n\
         Dependencies live in `desktop/ui/node_modules/` and iOS build output in `ios/.build/`.\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert!(
        output.status.success(),
        "runtime and build directories must not fail: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn fenced_code_paths_are_not_checked() {
    let repo = clean_fixture();
    let root = repo.path();
    fs::create_dir_all(root.join("crates")).expect("create crates dir");
    write_file(
        root,
        "docs/agents/domain.md",
        "# Domain\n\n```text\ncrates/missing\n```\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert!(
        output.status.success(),
        "fenced code paths must not fail: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn absent_root_readme_is_accepted() {
    let repo = clean_fixture();
    let root = repo.path();
    assert!(!root.join("README.md").exists());
    write_file(
        root,
        "AGENTS.md",
        "# Agents\n\nSee `docs/agents/domain.md`.\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert!(
        output.status.success(),
        "absent root README.md must not fail: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn markdown_links_inside_multi_backtick_code_spans_are_ignored() {
    let repo = clean_fixture();
    let root = repo.path();
    write_file(
        root,
        "docs/agents/domain.md",
        "# Domain\n\nLiteral syntax: ``[x](missing.md)``.\n",
    );

    let output = run_xtask(root, &["check-docs"]);
    assert!(
        output.status.success(),
        "link-like text in inline code spans must not fail: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
