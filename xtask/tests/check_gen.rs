use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use xtask::{CONTRACT_SWIFT_OUTPUT, CONTRACT_TS_OUTPUT, GENERATED_HEADER};

const FIXTURE_LIB_RS: &str = r#"#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct Greeting {
    pub message: String,
    pub display_name: String,
}

#[typeshare]
#[serde(rename_all = "snake_case")]
pub enum ServerFrameKind {
    Greeting,
}

#[typeshare]
#[serde(rename_all = "camelCase")]
pub struct GreetingFrame {
    pub kind: ServerFrameKind,
    pub message: String,
}
"#;

fn run_xtask(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(args)
        .current_dir(root)
        .output()
        .expect("spawn xtask binary")
}

fn fixture_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("create tempdir");
    let src = dir.path().join("crates/tessik-contract/src");
    fs::create_dir_all(&src).expect("create contract source directory");
    fs::write(src.join("lib.rs"), FIXTURE_LIB_RS).expect("write contract source");
    dir
}

#[test]
fn gen_writes_contract_outputs_and_check_gen_detects_and_recovers_drift() {
    let repo = fixture_repo();
    let root = repo.path();

    let output = run_xtask(root, &["gen"]);
    assert!(
        output.status.success(),
        "xtask gen failed to generate outputs: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let ts_path = root.join(CONTRACT_TS_OUTPUT);
    let swift_path = root.join(CONTRACT_SWIFT_OUTPUT);
    let ts = fs::read_to_string(&ts_path).expect("read generated TypeScript");
    let swift = fs::read_to_string(&swift_path).expect("read generated Swift");

    let header = format!("{GENERATED_HEADER}\n\n");
    assert!(ts.starts_with(&header), "TS header missing:\n{ts}");
    assert!(
        ts.contains("export interface Greeting {"),
        "TypeScript Greeting interface missing from output:\n{ts}"
    );
    assert!(
        ts.contains("displayName: string;"),
        "TypeScript renamed displayName field missing:\n{ts}"
    );
    assert!(
        ts.contains("export function decodeGreeting("),
        "TypeScript generated decoder missing:\n{ts}"
    );
    assert!(
        ts.contains("export function encodeGreeting("),
        "TypeScript generated encoder missing:\n{ts}"
    );
    assert!(
        ts.contains("canonicalJson("),
        "TypeScript canonical JSON runtime missing:\n{ts}"
    );
    assert!(
        ts.contains("export function dispatchServerFrame("),
        "TypeScript generated server-frame dispatch missing:\n{ts}"
    );
    assert!(
        ts.contains("export type ServerFrameOutcome ="),
        "TypeScript generated dispatch outcome type missing:\n{ts}"
    );
    assert!(swift.starts_with(&header), "no Swift header:\n{swift}");
    assert!(
        swift.contains("public struct Greeting: Codable {"),
        "Swift Greeting struct type missing:\n{swift}"
    );
    assert!(
        swift.contains("public let displayName: String"),
        "Swift renamed field missing:\n{swift}"
    );
    assert!(
        swift.contains("public func decodeGreeting("),
        "Swift generated decoder missing:\n{swift}"
    );
    assert!(
        swift.contains("public func encodeGreeting("),
        "Swift generated encoder missing:\n{swift}"
    );
    assert!(
        swift.contains("public enum ContractWire {"),
        "Swift generated contract wire runtime missing:\n{swift}"
    );
    assert!(
        swift.contains("public func dispatchServerFrame("),
        "Swift generated server-frame dispatch missing:\n{swift}"
    );
    assert!(
        swift.contains("public enum ContractServerFrameOutcome {"),
        "Swift generated dispatch outcome type missing:\n{swift}"
    );

    let output = run_xtask(root, &["check-gen"]);
    assert!(
        output.status.success(),
        "xtask check-gen failed on fresh output: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    fs::write(&ts_path, "corrupted\n").expect("corrupt generated TypeScript");
    let output = run_xtask(root, &["check-gen"]);
    assert!(!output.status.success(), "check-gen accepted drift");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(CONTRACT_TS_OUTPUT),
        "check-gen did not report the drifted output path on stderr:\n{stderr}"
    );
    assert_eq!(
        fs::read_to_string(&ts_path).expect("read corrupted TypeScript"),
        "corrupted\n",
        "check-gen rewrote drifted output"
    );

    let output = run_xtask(root, &["gen"]);
    assert!(
        output.status.success(),
        "xtask gen did not restore output: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run_xtask(root, &["check-gen"]);
    assert!(
        output.status.success(),
        "xtask check-gen failed after restore: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    fs::remove_file(&swift_path).expect("delete generated Swift");
    let output = run_xtask(root, &["check-gen"]);
    assert!(!output.status.success(), "check-gen accepted missing");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(CONTRACT_SWIFT_OUTPUT),
        "check-gen did not report the missing output path on stderr:\n{stderr}"
    );
    assert!(!swift_path.exists(), "check-gen recreated file");

    let output = run_xtask(root, &["gen"]);
    assert!(
        output.status.success(),
        "xtask gen did not recreate output: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run_xtask(root, &["check-gen"]);
    assert!(
        output.status.success(),
        "xtask check-gen failed after recreate: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn unknown_command_prints_usage_and_fails_without_writing() {
    let repo = fixture_repo();
    let root = repo.path();

    let output = run_xtask(root, &["unknown"]);
    assert!(!output.status.success(), "unknown command succeeded");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("usage:"),
        "unknown command did not print usage text to stderr:\n{stderr}"
    );
    assert!(!root.join(CONTRACT_TS_OUTPUT).exists());
    assert!(!root.join(CONTRACT_SWIFT_OUTPUT).exists());
}
